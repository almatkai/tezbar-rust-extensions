//! BookStack: search a BookStack server of the user's choice and list its books and shelves.
//!
//! The token goes to that server only: the shared HTTP client follows no redirect.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

/// As many as the API gives at once: search results, and books or shelves.
const RESULTS: usize = 100;
const LISTED: usize = 500;

/// The address of the server without a slash at the end. A home server may use plain http.
fn server(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    let clean = matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none();
    (clean && url.query().is_none() && url.fragment().is_none()).then(|| url.as_str().trim_end_matches('/').to_owned())
}

fn setup(payload: &Value) -> Result<(String, String), Fault> {
    let raw = kit::setting(payload, "baseUrl").ok_or_else(|| Fault::setup("BookStack Is Not Set Up", "Enter the address of your BookStack server and an API token in the extension settings."))?;
    let base = server(raw).ok_or_else(|| Fault::setup("Address Not Valid", "Enter the address of the server alone, for example https://docs.example.com, in the extension settings."))?;
    match (kit::key(payload, "tokenId"), kit::key(payload, "tokenSecret")) {
        (Some(id), Some(secret)) if !id.contains(':') => Ok((base, format!("Token {id}:{secret}"))),
        _ => Err(Fault::setup("API Token Missing", "Create a token on your BookStack profile page and enter its ID and secret in the extension settings.")),
    }
}

async fn ask(payload: &Value, path: &str) -> Result<Value, Fault> {
    let (base, token) = setup(payload)?;
    let reply = web::Request::get(format!("{base}/api/{path}")).allow_http().header("Authorization", token).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(20).send().await?;
    let answer = match reply.status {
        300..=399 => return Err(Fault::setup("The Server Moved", "This address leads to another one, and the token is not sent there. Enter the final address in the extension settings.")),
        401 => return Err(Fault::setup("Token Not Accepted", "BookStack did not accept the API token. Check its ID and secret in the extension settings.")),
        403 => return Err(Fault::setup("No Access", "BookStack refused the request. The role of your user needs the permission to use the API.")),
        404 => return Err(Fault::setup("API Not Found", "There is no BookStack API at this address. Check it in the extension settings.")),
        _ => kit::judge(&reply, "BookStack")?,
    };
    if answer["data"].is_array() { Ok(answer) } else { Err(kit::unreadable("BookStack")) }
}

/// The text of a piece of HTML.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        match after.split_once('>') {
            Some((_, next)) => rest = next,
            // No tag at all, only a sign.
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    let named = [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#039;", "'"), ("&#39;", "'"), ("&nbsp;", " "), ("&amp;", "&")];
    ui::clean_line(&named.iter().fold(out, |text, (from, to)| text.replace(from, to)), 300)
}

struct BookStack;

impl App for BookStack {
    fn home(&self, command: &str, payload: &Value) -> Value {
        match command {
            "show-all-books" => json!({"kind": "books", "search": "here"}),
            "show-all-shelves" => json!({"kind": "shelves", "search": "here"}),
            _ => json!({"kind": "search", "search": "remote", "query": ui::clean_line(kit::text(payload, "searchText"), 300)}),
        }
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = kit::text(screen, "kind").to_owned();
        if kind != "search" {
            let (base, _) = setup(payload)?;
            let mut rows: Vec<Value> = vec![];
            // Twenty pages are ten thousand books.
            for page in 0..20 {
                let answer = ask(payload, &format!("{kind}?count={LISTED}&offset={}&sort=%2Bname", page * LISTED)).await?;
                let found = kit::array(&answer["data"]);
                rows.extend(found.iter().map(|one| {
                    let path = format!("/{kind}/{}", sdk::encode_component(kit::text(one, "slug")));
                    json!({"name": kit::show(&one["name"]), "about": plain(kit::text(one, "description")), "url": format!("{base}{path}"), "path": path})
                }));
                let total = answer["total"].as_u64().and_then(|total| usize::try_from(total).ok()).unwrap_or(0);
                if found.is_empty() || rows.len() >= total {
                    break;
                }
            }
            screen["rows"] = json!(rows);
            return Ok(());
        }
        let query = kit::text(screen, "query").trim().to_owned();
        if query.is_empty() {
            // Say at once what is missing, not after the first word.
            setup(payload)?;
            screen["rows"] = json!([]);
            screen["more"] = json!(false);
            return Ok(());
        }
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let answer = ask(payload, &format!("search?query={}&page={page}&count={RESULTS}", sdk::encode_component(&query))).await?;
        let found = kit::array(&answer["data"]);
        let row = |one: &Value| json!({"name": kit::show(&one["name"]), "about": plain(kit::text(&one["preview_html"], "content")), "url": kit::text(one, "url"), "type": kit::show(&one["type"])});
        let mut rows = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        rows.extend(found.iter().map(row));
        let total = answer["total"].as_u64().and_then(|total| usize::try_from(total).ok()).unwrap_or(0);
        screen["more"] = json!(!found.is_empty() && rows.len() < total.min(2000));
        screen["page"] = json!(page);
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = kit::text(screen, "kind");
        let (title, hint, open, mark) = match kind {
            "books" => ("All Books", "Search books...", "Open in Browser", "📕"),
            "shelves" => ("All Shelves", "Search shelves...", "View Shelf", "📚"),
            _ => ("Search Documentation", "Search in BookStack", "Open URL", ""),
        };
        let rows = kit::array(&screen["rows"]);
        let (shown, more) = if kind == "search" { (rows.iter().collect(), screen["more"] == true) } else { kit::visible(screen, rows.iter(), |row| format!("{} {}", kit::text(row, "name"), kit::text(row, "about"))) };
        let again = kit::refresh(view);
        let mut children = vec![];
        for (index, row) in shown.into_iter().enumerate() {
            let (url, what) = (kit::text(row, "url"), kit::text(row, "type"));
            let mark = match what {
                "page" => "📄",
                "chapter" => "📑",
                "book" => "📕",
                "bookshelf" => "📚",
                _ if mark.is_empty() => "📄",
                _ => mark,
            };
            let actions = vec![kit::open(view, open, url), kit::copy(view, "Copy Link", url, "Copied the link"), again.clone()];
            let extra = if kind == "search" { what } else { kit::text(row, "path") };
            children.push(Row { id: &index.to_string(), title: kit::text(row, "name"), subtitle: kit::text(row, "about"), icon: kit::icon(mark, "blue"), extras: vec![extra.into()], actions }.build());
        }
        if children.is_empty() {
            let (title, message) = match (kind, kit::text(screen, "query").trim().is_empty()) {
                ("search", true) => ("Search BookStack", "Type a word to find pages, chapters, books and shelves."),
                (_, false) => ("No Results", "Nothing here matches these words."),
                _ => ("Nothing Here", "Your BookStack user can see none."),
            };
            children.push(kit::nothing(title, message, &[again]));
        }
        (title.into(), kit::list(children, kit::props(screen, hint, more)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&BookStack, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers() {
        for (raw, wanted) in [
            ("https://docs.example.com/", Some("https://docs.example.com")),
            (" http://192.168.1.2:6875/wiki/ ", Some("http://192.168.1.2:6875/wiki")),
            ("docs.example.com", None),
            ("ftp://docs.example.com", None),
            ("https://user:pass@docs.example.com", None),
            ("https://docs.example.com/?a=1", None),
            ("", None),
        ] {
            assert_eq!(server(raw).as_deref(), wanted, "{raw}");
        }
    }

    #[test]
    fn tokens_must_be_whole() {
        let payload = |id: &str, secret: &str| json!({"preferences": {"baseUrl": "https://a.example", "tokenId": id, "tokenSecret": secret}});
        assert_eq!(setup(&payload("a", "b")).unwrap().1, "Token a:b");
        for (id, secret) in [("", "b"), ("a", ""), ("a:b", "c"), ("a b", "c"), ("ключ", "c")] {
            assert!(setup(&payload(id, secret)).is_err_and(|fault| fault.settings), "{id}");
        }
    }

    #[test]
    fn html_becomes_text() {
        assert_eq!(plain("...some <strong>тест</strong>\n text &amp; &lt;b&gt;"), "...some тест text & <b>");
        assert_eq!((plain("1 < 2"), plain("<b"), plain("")), ("1 < 2".into(), "<b".into(), String::new()));
    }
}
