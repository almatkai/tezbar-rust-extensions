//! Rebrandly: the short links of an account, with creating, changing and deleting.
use crate::kit::{self, array, text, After, App, Choice, Errors, Fault, Page, Row, View};
use crate::net::{address, part, Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::{Body, Request};

const LINKS: &str = "https://api.rebrandly.com/v1/links";
const PAGE: usize = 25;
const LOOK: &str = "Refresh the list before you try again.";

/// `slashtag - Already exists`, or the general message.
fn reason(answer: &Value) -> Option<String> {
    let first = &answer["errors"][0];
    let general = answer["message"].as_str().or_else(|| answer.as_str());
    match (first["property"].as_str(), first["message"].as_str()) {
        (Some(property), Some(message)) => Some(format!("{property} - {message}")),
        (_, Some(message)) => Some(message.into()),
        _ => general.map(str::to_owned),
    }
}

struct Client(Service);

impl Client {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let secret = kit::token(payload, "apiKey", "API Key", "Create an API key in your Rebrandly account under API, and paste it into the settings.")?;
        Ok(Self(Service { name: "Rebrandly", reason, secret }))
    }

    fn signed(&self, request: Request) -> Request {
        request.header("apikey", &self.0.secret).header("Accept", "application/json")
    }

    /// A page of links and the id that the next page starts after.
    async fn page(&self, after: &str) -> Result<(Vec<Value>, Value), Fault> {
        let limit = PAGE.to_string();
        let mut query = vec![("orderBy", "slashtag"), ("orderDir", "asc"), ("limit", limit.as_str())];
        if !after.is_empty() {
            query.push(("last", after));
        }
        let url = address(LINKS, &query);
        let answer = self.0.read(|| self.signed(Request::get(&url))).await?;
        let rows: Vec<Value> = array(&answer).iter().filter(|link| !text(link, "id").is_empty()).map(slim).collect();
        let last = rows.last().filter(|_| array(&answer).len() >= PAGE).map_or(Value::Null, |link| link["id"].clone());
        Ok((rows, last))
    }

    async fn save(&self, id: &str, fields: Value) -> Result<Value, Fault> {
        let url = if id.is_empty() { LINKS.to_owned() } else { format!("{LINKS}/{}", part(id)) };
        self.0.change(self.signed(Request::post(url, fields)), LOOK).await
    }

    async fn delete(&self, id: &str) -> Result<Value, Fault> {
        let request = Request::new(reqwest::Method::DELETE, format!("{LINKS}/{}", part(id))).body(Body::Empty);
        self.0.change(self.signed(request), LOOK).await
    }
}

/// Only what the list shows.
fn slim(link: &Value) -> Value {
    let kept = ["id", "title", "slashtag", "destination", "shortUrl", "https", "favourite", "clicks", "createdAt"];
    kept.iter().map(|name| ((*name).to_owned(), link[*name].clone())).collect::<serde_json::Map<_, _>>().into()
}

fn short(link: &Value) -> String {
    format!("{}://{}", if link["https"] == false { "http" } else { "https" }, text(link, "shortUrl"))
}

/// The start of a long title.
fn shortened(title: &str) -> String {
    let mut out: String = title.chars().take(48).collect();
    if title.chars().count() > 48 {
        out.push('…');
    }
    out
}

struct Rebrandly;

impl Rebrandly {
    fn form(screen: &Value, view: &mut View) -> Page {
        let link = &screen["link"];
        let changes = link.is_object();
        let title = if changes { "Update Link" } else { "Create New Link" };
        let actions = vec![view.submit(if changes { "Update Link" } else { "New Link" }, "save", Value::Null)];
        let mut fields = vec![kit::input("destination", "Destination URL", screen, text(link, "destination"), "The long address to shorten")];
        if changes {
            fields.insert(0, kit::describe("Short Link", &kit::line(&short(link))));
            fields.push(kit::input("title", "Link Title", screen, text(link, "title"), "Left empty, the title stays as it is"));
        } else {
            fields.push(kit::input("slashtag", "Ending", screen, "", "Optional, for example card; a random one otherwise"));
            fields.push(kit::input("title", "Link Title", screen, "", "Optional, helps you to find the link again"));
        }
        Page::new(title, kit::form(fields, actions))
    }
}

impl App for Rebrandly {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "links", "local": true, "filter": ""})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "links" {
            let (rows, next) = Client::new(payload)?.page("").await?;
            screen["rows"] = json!(rows);
            screen["next"] = next;
        }
        Ok(())
    }

    async fn more(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (rows, next) = Client::new(payload)?.page(text(screen, "next")).await?;
        let known = array(&screen["rows"]).to_vec();
        let new = rows.into_iter().filter(|link| !known.iter().any(|old| old["id"] == link["id"]));
        screen["rows"] = known.iter().cloned().chain(new).collect();
        screen["next"] = next;
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choice = Choice { tooltip: "Filter", key: "filter", selected: text(screen, "filter"), reload: false, keep: None };
        (screen["kind"] == "links").then(|| choice.build(view, &kit::options(&[("", "All"), ("starred", "Starred"), ("notStarred", "Not Starred")])))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" {
            return Self::form(screen, view);
        }
        let query = text(screen, "query");
        let (links, more) = kit::chosen(screen, |link| {
            let starred = link["favourite"] == true;
            let fits = match text(screen, "filter") {
                "starred" => starred,
                "notStarred" => !starred,
                _ => true,
            };
            fits && kit::fits(query, &format!("{} {} {}", text(link, "title"), text(link, "slashtag"), text(link, "shortUrl")))
        });
        let create = |view: &mut View| {
            let id = view.action("Create New Link", "push", json!({"kind": "form"}));
            kit::key(view, "n");
            id
        };
        let rows: Vec<Value> = links
            .into_iter()
            .map(|link| {
                let url = short(link);
                let mut actions = vec![view.action("Open in Browser", "open", url.as_str()), kit::copy(view, "Copy Link", &url, "Link Copied")];
                actions.push(view.action("Update Link", "push", json!({"kind": "form", "link": link})));
                kit::key(view, "e");
                actions.push(create(view));
                actions.push(kit::danger(view, "Delete Link…", "delete", link.clone()));
                actions.push(kit::refresh(view));
                let clicks = link["clicks"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                Row {
                    id: text(link, "id"),
                    title: &shortened(text(link, "title")),
                    subtitle: text(link, "shortUrl"),
                    icon: kit::glyph("🔗"),
                    accessories: vec![kit::note(if link["favourite"] == true { "★" } else { "" }), kit::note(kit::count(clicks, "click")), kit::note(kit::day(text(link, "createdAt")))],
                    actions,
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let mut actions = vec![create(view)];
            let left = !screen["next"].is_null();
            if left {
                actions.insert(0, view.action("Load More Links", "more", Value::Null));
            }
            actions.push(kit::refresh(view));
            let message = if left { "None of the links loaded so far matches." } else { "None of your links matches." };
            let none = kit::rows_or(vec![], "No Links", message, &actions);
            return Page::new("Rebrandly", kit::list(none, kit::searched("Search by title or ending", screen, more)));
        }
        let loaded = kit::count(array(&screen["rows"]).len(), "Link");
        let section = tezbar_port_kit::ui::section(&loaded, rows);
        Page::new("Rebrandly", kit::list(vec![section], kit::searched("Search by title or ending", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let client = Client::new(payload)?;
        if verb == "delete" {
            let title = format!("Delete “{}”?", kit::line(text(&data, "title")));
            let message = format!("The short link {} will stop working for everyone. This cannot be undone.", text(&data, "shortUrl"));
            if !kit::confirm(ctx, &title, &message, "Delete").await? {
                return Ok(After::Stay);
            }
            client.delete(text(&data, "id")).await?;
            screen["rows"] = array(&screen["rows"]).iter().filter(|link| link["id"] != data["id"]).cloned().collect();
            return Ok(After::Said("Link Deleted".into(), text(&data, "shortUrl").into()));
        }
        kit::typed(screen, payload);
        let (destination, title, ending) = (kit::entry(payload, "destination"), kit::entry(payload, "title"), kit::entry(payload, "slashtag"));
        kit::check(screen, kit::target(destination).map(|error| ("destination".to_owned(), error.to_owned())).into_iter().collect::<Errors>())?;
        // The service keeps every property that is left out, and the title also when it is empty.
        let mut fields = serde_json::Map::from_iter([("destination".to_owned(), json!(destination))]);
        for (name, value) in [("title", title), ("slashtag", ending)] {
            if !value.is_empty() {
                fields.insert(name.into(), json!(value));
            }
        }
        let known = screen["link"].is_object();
        let saved = client.save(text(&screen["link"], "id"), Value::Object(fields)).await?;
        Ok(After::Done(if known { "Link Updated" } else { "Link Created" }.into(), kit::line(text(&saved, "shortUrl"))))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Rebrandly, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_name_the_field() {
        assert_eq!(reason(&json!({"message": "Invalid", "errors": [{"property": "slashtag", "message": "Already exists"}]})).as_deref(), Some("slashtag - Already exists"));
        assert_eq!(reason(&json!({"message": "Invalid", "errors": []})).as_deref(), Some("Invalid"));
        assert_eq!(reason(&json!([1])), None);
    }

    #[test]
    fn long_titles_are_cut_between_characters() {
        assert_eq!(shortened("Ёжик 🦔"), "Ёжик 🦔");
        assert_eq!(shortened(&"Ё".repeat(60)), format!("{}…", "Ё".repeat(48)));
    }
}
