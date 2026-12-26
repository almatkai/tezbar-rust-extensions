//! Bookmarks on the user's own Readeck server.
use crate::{kit::{self, array, text, After, App, Choice, Fault, Page, Row, View}, net::{address, part, server, Service}};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const PAGE: usize = 30;
const KINDS: [(&str, &str); 4] = [("all", "All"), ("unread", "Unread"), ("archived", "Archived"), ("favorite", "Favorite")];

struct Readeck;

/// Readeck explains itself in `message`, or beside the field that is wrong.
fn reason(answer: &Value) -> Option<String> {
    let mut fields = answer["fields"].as_object().into_iter().flatten();
    let first = fields.find_map(|(name, field)| Some(format!("{name}: {}", field["errors"][0].as_str()?)));
    first.or_else(|| Some(answer["errors"][0].as_str().or(answer["message"].as_str())?.to_owned()))
}

struct Access {
    base: String,
    service: Service,
}

impl Access {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let raw = kit::pref(payload, "serverUrl");
        if raw.is_empty() {
            return Err(Fault::setup("Readeck URL Needed", "Enter the address of your Readeck server in the extension settings, for example https://readeck.example.com."));
        }
        let base = server(&raw).ok_or_else(|| Fault::setup("Check the Readeck URL", "The address in the extension settings has to begin with https:// or http:// and to name only the server."))?;
        let token = kit::token(payload, "apiToken", "API Token", "Create a token on your Readeck server under Profile, API Tokens, and enter it in the extension settings.")?;
        Ok(Self { base, service: Service { name: "Readeck", reason, secret: token } })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> web::Request {
        // Plain http only happens when the user wrote the address that way.
        web::Request::new(method, format!("{}/api/{path}", self.base)).bearer(&self.service.secret).header("Accept", "application/json").allow_http()
    }

    /// One page of bookmarks and whether there may be another one.
    async fn page(&self, screen: &Value, from: usize) -> Result<(Vec<Value>, bool), Fault> {
        let (limit, offset) = (PAGE.to_string(), from.to_string());
        let mut query = vec![("limit", limit.as_str()), ("offset", offset.as_str()), ("search", text(screen, "query").trim()), ("sort", "-created")];
        match text(screen, "kind") {
            "unread" => query.push(("is_archived", "false")),
            "archived" => query.push(("is_archived", "true")),
            "favorite" => query.push(("is_marked", "true")),
            _ => {}
        }
        let answer = self.service.read(|| self.request(reqwest::Method::GET, &address("bookmarks", &query))).await?;
        let found = answer.as_array().ok_or_else(|| self.service.strange())?;
        let rows = found.iter().filter(|row| !kit::id(&row["id"]).is_empty()).map(|row| {
            json!({
                "id": kit::id(&row["id"]),
                "title": kit::line(text(row, "title")),
                "about": kit::line(text(row, "description")),
                "site": kit::line(text(row, "site_name")),
                // The page of a bookmark has the address of its API entry without `/api`.
                "href": text(row, "href").replacen("/api", "", 1),
                "url": text(row, "url"),
            })
        });
        Ok((rows.collect(), found.len() >= PAGE))
    }
}

impl App for Readeck {
    fn home(&self, payload: &Value) -> Value {
        if payload["command"] == "add" { json!({"form": true}) } else { json!({"server": true, "query": ""}) }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let access = Access::new(payload)?;
        if screen["form"] == true {
            return Ok(());
        }
        if screen["kind"].is_null() {
            screen["kind"] = json!(kit::remembered(ctx, "kind").await.unwrap_or_else(|| "all".into()));
        }
        if !text(screen, "query").is_empty() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        screen["rows"] = json!([]);
        let (rows, more) = access.page(screen, 0).await?;
        screen["next"] = if more { json!(rows.len()) } else { Value::Null };
        screen["rows"] = json!(rows);
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let from = array(&screen["rows"]).len();
        let (rows, more) = Access::new(payload)?.page(screen, from).await?;
        screen["next"] = if more { json!(from + rows.len()) } else { Value::Null };
        if let Some(all) = screen["rows"].as_array_mut() {
            // A bookmark that was added meanwhile moves the others down.
            let new: Vec<Value> = rows.into_iter().filter(|row| !all.iter().any(|old| old["id"] == row["id"])).collect();
            all.extend(new);
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choice = Choice { tooltip: "Select Search Type", key: "kind", selected: text(screen, "kind"), reload: true, keep: Some("kind") };
        (screen["server"] == true).then(|| choice.build(view, &kit::options(&KINDS)))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["form"] == true {
            let add = view.submit("Add Link", "add", Value::Null);
            kit::key(view, "s");
            let fields = vec![
                kit::input("url", "URL", screen, "", "https://example.com/"),
                kit::input("title", "Title", screen, "", "Taken from the page if empty"),
                kit::input("labels", "Labels", screen, "", "label-1, label-2"),
            ];
            return Page::new("Add a Link", kit::form(fields, vec![add]));
        }
        let again = kit::refresh(view);
        let rows = array(&screen["rows"]).iter().map(|row| {
            let (href, url) = (text(row, "href"), text(row, "url"));
            let mut actions = vec![];
            if !href.is_empty() {
                actions.push(view.action("Open in Browser", "open", href));
            }
            if !url.is_empty() {
                actions.push(view.action("Open the Source Site", "open", url));
            }
            actions.push(kit::copy(view, "Copy to Clipboard", if href.is_empty() { url } else { href }, "Link copied"));
            actions.push(kit::danger(view, "Delete Bookmark", "delete", json!({"id": row["id"], "title": row["title"]})));
            kit::key(view, "d");
            actions.push(again.clone());
            let title = Some(text(row, "title")).filter(|title| !title.is_empty()).unwrap_or(url);
            Row { id: text(row, "id"), title, subtitle: text(row, "about"), icon: kit::glyph("🔖"), accessories: vec![kit::note(text(row, "site"))], actions }.build()
        });
        let rows = kit::rows_or(rows.collect(), "No Bookmarks Found", "Try other words or another search type.", std::slice::from_ref(&again));
        Page::new("Readeck Bookmarks", kit::list(rows, kit::searched("Search bookmarks", screen, !screen["next"].is_null())))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let access = Access::new(payload)?;
        match verb {
            "delete" => {
                let title = kit::line(text(&data, "title"));
                let question = format!("“{title}” is removed from your Readeck server, with its saved copy and highlights. This cannot be undone.");
                if !kit::confirm(ctx, "Delete this bookmark?", &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                let request = access.request(reqwest::Method::DELETE, &format!("bookmarks/{}", part(text(&data, "id"))));
                access.service.change(request, "Refresh the list to see whether the bookmark is gone.").await?;
                Ok(After::Changed("Bookmark deleted".into(), title))
            }
            "add" => {
                kit::typed(screen, payload);
                let (link, labels) = (kit::entry(payload, "url"), kit::entry(payload, "labels"));
                let good = web::safe_link(link);
                let errors = if good.is_none() { vec![("url".to_owned(), "Enter a web address that begins with https:// or http://".to_owned())] } else { vec![] };
                kit::check(screen, errors)?;
                let labels: Vec<&str> = labels.split(',').map(str::trim).filter(|label| !label.is_empty()).collect();
                let mut request = access.request(reqwest::Method::POST, "bookmarks");
                request.body = web::Body::Json(json!({"url": good, "title": kit::entry(payload, "title"), "labels": labels}));
                access.service.change(request, "Look at your bookmarks before you add the link again.").await?;
                Ok(After::Done("Link added".into(), "Readeck is saving the page.".into()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Readeck, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readeck_explains_a_refusal_in_three_ways() {
        let answer = json!({"is_valid": false, "errors": null, "fields": {"labels": {"errors": null}, "url": {"errors": ["invalid URL"]}}});
        assert_eq!(reason(&answer).as_deref(), Some("url: invalid URL"));
        assert_eq!(reason(&json!({"message": "Forbidden", "errors": []})).as_deref(), Some("Forbidden"));
        assert_eq!(reason(&json!([1])), None);
    }

    #[test]
    fn the_settings_are_checked() {
        let access = |url: &str, token: &str| Access::new(&json!({"preferences": {"serverUrl": url, "apiToken": token}}));
        assert_eq!(access("https://r.example/", "t").map(|access| access.base).ok().as_deref(), Some("https://r.example"));
        for (url, token) in [("", "t"), ("r.example", "t"), ("https://r.example", ""), ("https://r.example", "ключ")] {
            assert!(access(url, token).is_err_and(|fault| fault.settings), "{url} {token}");
        }
    }
}
