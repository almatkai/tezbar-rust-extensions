//! Links saved in Shiori.
use crate::{
    shared::{self, Failure, ACTION, DISPOSE, MORE, RUN, SEARCH},
    tab,
    tray::{self, Menu},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::{self, Body, Request};

const NAME: &str = "Shiori";
const SITE: &str = "https://www.shiori.sh";
const HOME: &str = "https://www.shiori.sh/home";
const KEY_PAGE: &str = "https://www.shiori.sh/settings";
const PAGE: usize = 100;
const MOST: usize = 1000;
const FILTERS: [(&str, &str); 3] = [("all", "All Links"), ("unread", "Unread"), ("read", "Read")];

fn key(payload: &Value) -> Result<String, String> {
    shared::credential(payload, "apiKey", "Shiori API key")
}

/// Every good answer of Shiori carries `success: true`.
async fn api(method: Method, path: &str, body: Option<Value>, key: &str) -> Result<Value, Failure> {
    let request = Request::new(method, format!("{SITE}/api/links{path}")).bearer(key).body(body.map_or(Body::Empty, Body::Json));
    let answer = shared::json(request, NAME, &[key]).await?;
    if answer["success"] == true {
        return Ok(answer);
    }
    let reason = shared::line_or(ui::text(&answer, "error"), 200, "It gave no reason.").replace(key, "***");
    Err(format!("Shiori did not do this. {reason}").into())
}

/// A typed address: `https://` is added when missing, and only web links pass.
fn web_link(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let wrong = "This is not a web link";
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return Err(wrong.into());
    }
    // `example.com:8080` parses as a scheme, so only `://` counts as one.
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let link = web::safe_link(&full).ok_or(wrong)?;
    let host = url::Url::parse(&link).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    if host.contains('.') || host.starts_with('[') || host == "localhost" { Ok(link) } else { Err(wrong.into()) }
}

async fn save(link: &str, title: &str, key: &str) -> Result<&'static str, Failure> {
    let mut body = json!({"url": link});
    if !title.is_empty() {
        body["title"] = json!(shared::clip(title, 500));
    }
    let answer = api(Method::POST, "", Some(body), key).await?;
    tray::wake();
    Ok(if answer["duplicate"] == true { "Already in Shiori" } else { "Saved to Shiori" })
}

// ---------------------------------------------------------------- list

async fn load(state: &mut Value, key: &str) -> Result<(), Failure> {
    let offset = shared::rows(state, "links").len();
    let read = Some(ui::text(state, "filter")).filter(|f| !f.is_empty()).unwrap_or("all");
    let query = ui::text(state, "query").trim();
    let mut path = format!("?limit={PAGE}&offset={offset}&read={read}&sort=newest");
    if !query.is_empty() {
        path = format!("{path}&search={}", sdk::encode_component(query));
    }
    let answer = api(Method::GET, &path, None, key).await?;
    let fresh = shared::rows(&answer, "links").to_vec();
    let total = answer["total"].as_u64().unwrap_or(0) as usize;
    let mut links = shared::rows(state, "links").to_vec();
    state["more"] = json!(!fresh.is_empty() && offset + fresh.len() < total && links.len() + fresh.len() < MOST);
    // A link saved meanwhile moves the pages, so the same one may come twice.
    for link in fresh {
        if !links.iter().any(|known| known["id"] == link["id"]) {
            links.push(json!({
                "id": link["id"], "url": link["url"], "domain": link["domain"], "author": link["author"],
                "title": shared::line_or(ui::text(&link, "title"), 500, ""), "summary": ui::bounded(ui::text(&link, "summary"), 4000),
                "created_at": link["created_at"], "read_at": link["read_at"],
            }));
        }
    }
    state["links"] = json!(links);
    Ok(())
}

fn name(link: &Value) -> String {
    let address = shared::line_or(ui::text(link, "url"), 200, "Untitled");
    shared::line_or(ui::text(link, "title"), 200, &address)
}

fn row(view: &mut View, index: usize, link: &Value, detail: bool) -> Value {
    let url = ui::text(link, "url");
    let summary = ui::text(link, "summary").trim();
    let unread = link["read_at"].is_null();
    let mut ids = vec![view.action("Open Link", "open", url), view.action("Copy Link", "copy", url)];
    if !summary.is_empty() {
        ids.push(view.action("Copy Summary", "copy", summary));
    }
    ids.push(view.action(if unread { "Mark as Read" } else { "Move to Inbox" }, "read", json!({"index": index, "read": unread})));
    ids.push(view.action("Edit Title & Summary", "edit", index));
    ids.push(view.action(if detail { "Hide Details" } else { "Show Details" }, "detail", !detail));
    ids.push(view.action("Save Link from Clipboard", "clipboard", Value::Null));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let delete = view.action("Delete Link", "delete", index);
    shared::destructive(view, &delete);
    ids.push(delete);
    let domain = shared::line_or(ui::text(link, "domain"), 60, "");
    let day = shared::day_text(&link["created_at"]);
    let accessory = if unread { format!("Unread · {day}") } else { day };
    let mut row = ui::list_item(&format!("link-{index}"), &name(link), if detail { "" } else { &domain }, Some(&accessory), ids);
    if detail {
        let label = |title: &str, text: &str| shared::label("List.Item.Detail", title, text);
        let metadata = [
            label("Site", &domain),
            label("Author", &shared::line_or(ui::text(link, "author"), 100, "")),
            label("Saved", &shared::time_text(&link["created_at"])),
            label("Read", &shared::time_text(&link["read_at"])),
            label("Link", &shared::clip(url, 300)),
        ];
        let text = if summary.is_empty() { "*No summary yet.*".into() } else { shared::preview(summary) };
        shared::pane(&mut row, &format!("# {}\n\n{text}", ui::escape_markdown(&name(link))), metadata.into_iter().flatten().collect());
    }
    row
}

fn edit_form(state: &mut Value, index: usize) -> Value {
    let link = state["links"][index].clone();
    let mut view = View::default();
    view.submit("Save", "save-edit", index);
    let mut root = ui::node("Form", json!({}), vec![
        shared::note("Link", &shared::clip(ui::text(&link, "url"), 300)),
        shared::required(shared::input("TextField", "title", "Title", ui::text(&link, "title"), "")),
        shared::input("TextArea", "summary", "Summary", ui::text(&link, "summary"), "What it is about"),
    ]);
    shared::go_back(&mut view, &mut root);
    view.finish(state, "Edit Link", root)
}

async fn render(payload: &Value, state: &mut Value) -> Value {
    let key = match key(payload) {
        Ok(key) => key,
        Err(text) => return shared::setup(state, NAME, &format!("{text} In Shiori, find it under Settings, API."), KEY_PAGE),
    };
    if let Some(index) = state["edit"].as_u64() {
        return edit_form(state, index as usize);
    }
    if !state["links"].is_array() {
        if let Err(failure) = load(state, &key).await {
            return shared::failed(state, NAME, &failure.text, false);
        }
    }
    let detail = state["detail"] == true;
    let mut view = View::default();
    let links = shared::rows(state, "links").to_vec();
    let rows: Vec<Value> = links.iter().enumerate().map(|(index, link)| row(&mut view, index, link, detail)).collect();
    let showing = detail && !rows.is_empty();
    let body = if rows.is_empty() {
        let ids = [view.action("Save Link from Clipboard", "clipboard", Value::Null), view.action("Refresh", "refresh", Value::Null)];
        let empty = ui::text(state, "query").trim().is_empty();
        let (head, text) = if empty { ("No links here", "Save one with Save Link, or choose another filter.") } else { ("Nothing found", "Try fewer or other words.") };
        ui::empty("List.EmptyView", head, text, &ids)
    } else {
        ui::section("Links", rows)
    };
    let filter = Some(ui::text(state, "filter")).filter(|f| !f.is_empty()).unwrap_or("all").to_owned();
    let props = json!({
        "searchBarPlaceholder": "Search saved links", "__hasServerSearch": true, "filtering": false, "isShowingDetail": showing,
        "searchBarAccessory": view.dropdown("Filter", &filter, "filter", FILTERS.into_iter()),
        "pagination": {"hasMore": state["more"] == true, "pageSize": PAGE},
    });
    view.finish(state, "Shiori Links", shared::list(props, vec![body]))
}

/// The id of a link on screen, ready for a request path.
fn id_at(state: &Value, data: &Value) -> Result<(usize, String), String> {
    let index = data.as_u64().unwrap_or(u64::MAX) as usize;
    let id = shared::plain(&state["links"][index]["id"]);
    if id.is_empty() { Err("This link is no longer in the list. Press Refresh.".into()) } else { Ok((index, id)) }
}

fn drop_link(state: &mut Value, index: usize) {
    if let Some(links) = state["links"].as_array_mut().filter(|links| index < links.len()) {
        links.remove(index);
    }
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let mut said = "";
    match verb {
        "filter" => {
            state["filter"] = payload["formValues"]["value"].clone();
            state["links"] = Value::Null;
        }
        "refresh" => state["links"] = Value::Null,
        "detail" => state["detail"] = data.clone(),
        "edit" => state["edit"] = data.clone(),
        "back" => state["edit"] = Value::Null,
        "clipboard" => {
            let link = web_link(&shared::clipboard(ctx).await).map_err(|_| "Copy a web link first")?;
            said = save(&link, "", &key(payload)?).await?;
            state["links"] = Value::Null;
        }
        "read" => {
            let (index, id) = id_at(state, &data["index"])?;
            let read = data["read"] == true;
            api(Method::PATCH, "", Some(json!({"ids": [id], "read": read})), &key(payload)?).await?;
            tray::wake();
            if matches!(ui::text(state, "filter"), "read" | "unread") {
                drop_link(state, index);
            } else {
                state["links"][index]["read_at"] = if read { json!(chrono::Utc::now().to_rfc3339()) } else { Value::Null };
            }
            said = if read { "Marked as read" } else { "Moved to the inbox" };
        }
        "save-edit" => {
            let (index, id) = id_at(state, data)?;
            let (title, summary) = (shared::typed(payload, "title"), shared::typed(payload, "summary"));
            if title.is_empty() {
                return Err("Give the link a title".into());
            }
            if title.chars().count() > 500 || summary.chars().count() > 2000 {
                return Err("Shiori takes at most 500 characters for a title and 2000 for a summary".into());
            }
            let body = json!({"title": title, "summary": if summary.is_empty() { Value::Null } else { json!(summary) }});
            api(Method::PATCH, &format!("/{}", sdk::encode_component(&id)), Some(body), &key(payload)?).await?;
            state["links"][index]["title"] = json!(title);
            state["links"][index]["summary"] = json!(summary);
            state["edit"] = Value::Null;
            said = "Saved";
        }
        "delete" => {
            let (index, id) = id_at(state, data)?;
            let question = format!("Delete “{}”?", shared::clip(&name(&state["links"][index]), 80));
            if !shared::confirm(ctx, &question, "Shiori removes the link from your library.", "Delete Link").await {
                return Ok(sdk::unchanged());
            }
            api(Method::DELETE, &format!("/{}", sdk::encode_component(&id)), None, &key(payload)?).await?;
            tray::wake();
            drop_link(state, index);
            said = "Link deleted";
        }
        _ => {}
    }
    let view = render(payload, state).await;
    Ok(if said.is_empty() { view } else { shared::with_toast(view, said) })
}

// ---------------------------------------------------------------- menu

pub fn ready(prefs: &Value) -> Result<(), String> {
    key(&json!({"preferences": prefs})).map(|_| ())
}

pub async fn menu(prefs: &Value) -> Menu {
    let answer = match key(&json!({"preferences": prefs})) {
        Ok(key) => api(Method::GET, "?limit=5&offset=0&read=unread&sort=newest", None, &key).await.map_err(|failure| failure.text),
        Err(text) => Err(text),
    };
    match answer {
        Ok(answer) => fill(&answer),
        Err(text) => {
            let mut menu = Menu::new("", "Shiori");
            menu.text(&text);
            menu.item("Open Shiori", "open", json!(HOME));
            menu
        }
    }
}

fn fill(answer: &Value) -> Menu {
    let links = shared::rows(answer, "links");
    let total = answer["total"].as_u64().unwrap_or(links.len() as u64);
    let title = if total == 0 { String::new() } else { total.to_string() };
    let mut menu = Menu::new(&title, &format!("Shiori: {total} unread"));
    menu.text(&if total == 0 { "Nothing unread".to_owned() } else { format!("{total} unread") });
    for link in links.iter().filter(|link| web::safe_link(ui::text(link, "url")).is_some()).take(5) {
        menu.item(&name(link), "open", link["url"].clone());
    }
    let hidden = total.saturating_sub(links.len() as u64);
    if hidden > 0 {
        menu.item(&format!("{hidden} more"), "open", json!(HOME));
    }
    menu.separator();
    menu.item("Open Shiori", "open", json!(HOME));
    menu
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        (_, DISPOSE) => return Ok(sdk::unchanged()),
        ("save-link", _) => {
            let arguments = &payload["argumentValues"];
            let link = web_link(ui::text(arguments, "url"))?;
            return Ok(sdk::no_view(save(&link, ui::text(arguments, "title").trim(), &key(payload)?).await?));
        }
        ("save-tab", _) => {
            let key = key(payload)?;
            let link = web_link(&tab::current().await?).map_err(|_| "The open tab is not a web page")?;
            return Ok(sdk::no_view(save(&link, "", &key).await?));
        }
        (_, RUN) => *state = json!({"filter": "all"}),
        (_, SEARCH) => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            state["links"] = Value::Null;
        }
        (_, MORE) if state["more"] == true => load(state, &key(payload)?).await?,
        (_, ACTION) => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                return act(ctx, &verb, &data, payload, state).await;
            }
        }
        _ => {}
    }
    Ok(render(payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_links_are_completed_and_checked() {
        for (raw, want) in [
            ("example.com/a", "https://example.com/a"),
            (" http://example.com ", "http://example.com/"),
            ("example.com:8080/x", "https://example.com:8080/x"),
            ("localhost:3000", "https://localhost:3000/"),
            ("https://пример.рф/", "https://xn--e1afmkfd.xn--p1ai/"),
        ] {
            assert_eq!(web_link(raw).unwrap(), want);
        }
        for bad in ["", "hello", "two words.com", "javascript:alert(1)", "ftp://example.com", "https://u:p@example.com", "🎉"] {
            assert!(web_link(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_menu_counts_what_it_does_not_show() {
        let menu = fill(&json!({"total": 7, "links": [
            {"title": "Кот 🐈", "url": "https://a.example"}, {"title": "bad", "url": "javascript:1"}]}));
        let titles: Vec<&str> = menu.items.iter().map(|i| ui::text(i, "title")).collect();
        assert_eq!(titles, ["7 unread", "Кот 🐈", "5 more", "", "Open Shiori"]);
        assert_eq!(fill(&json!({"total": 0})).items[0]["title"], "Nothing unread");
    }
}
