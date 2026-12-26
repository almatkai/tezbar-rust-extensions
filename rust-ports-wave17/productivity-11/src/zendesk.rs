//! Zendesk: searches the articles of a help center that everybody can read. No key is involved.
use crate::html::{self, Converter};
use crate::kit::{self, array, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::{self, address, Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;
use url::Url;

/// The name under which the chosen language is remembered.
const LANGUAGE: &str = "zendesk-locale";

fn service() -> Service {
    let reason = |answer: &Value| answer["error"]["message"].as_str().or_else(|| answer["description"].as_str()).or_else(|| answer["error"].as_str()).map(str::to_owned);
    Service { name: "The help center", reason, secret: String::new() }
}

fn center(payload: &Value) -> Result<String, Fault> {
    let raw = kit::pref(payload, "supportCenter");
    net::host(&raw).ok_or_else(|| Fault::setup("Check the Support Center", "Enter only the domain of the help center in the settings, such as support.mycompany.com, without anything before or after it."))
}

/// The article text as Markdown. Converting happens away from the network thread.
async fn articles(host: &str, answer: &Value, room: usize) -> Result<Vec<Value>, Fault> {
    let base = Url::parse(&format!("https://{host}/")).map_err(|_| Fault::unknown())?;
    let found = array(&answer["results"]).to_vec();
    let work = move || {
        let convert = |article: &Value| {
            let url = tezbar_port_kit::web::safe_link(text(article, "html_url"))?;
            let body = text(article, "body");
            let markdown = if body.trim().is_empty() { String::new() } else { Converter { base: &base }.page(html::page(body).tree.root()) };
            let markdown = if markdown.is_empty() { "This article has no text.".to_owned() } else { kit::plain(&markdown, room) };
            Some(json!({"id": kit::id(&article["id"]), "url": url, "title": kit::line(text(article, "title")), "body": markdown}))
        };
        found.iter().filter_map(convert).collect()
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "The articles could not be read".into())
}

struct Zendesk;

impl Zendesk {
    /// A page of results, and the number of the next one.
    async fn search(host: &str, screen: &Value, page: u64) -> Result<(Vec<Value>, Value), Fault> {
        let number = page.to_string();
        let mut query = vec![("query", text(screen, "query").trim()), ("page", number.as_str())];
        let locale = text(screen, "locale");
        if !locale.is_empty() {
            query.push(("locale", locale));
        }
        let url = address(&format!("https://{host}/api/v2/help_center/articles/search.json"), &query);
        let service = service();
        // Nothing secret is sent, so a help center that moved may say where to.
        let reply = service.ask(|| Request::get(&url).limit(12 * 1024 * 1024).follow()).await?;
        if reply.status == 400 {
            // A search the service finds too short or odd has no results.
            return Ok((vec![], Value::Null));
        }
        let answer = service.judge(&reply)?;
        let next = if answer["next_page"].is_string() { json!(page.saturating_add(1)) } else { Value::Null };
        Ok((articles(host, &answer, 60_000).await?, next))
    }

    async fn locales(host: &str) -> Result<Value, Fault> {
        let url = format!("https://{host}/api/v2/locales/");
        let answer = service().read(|| Request::get(&url).follow()).await?;
        let all = answer["locales"].as_array().ok_or_else(|| Fault::titled("No Help Center", "This address does not answer like a Zendesk help center. Check it in the settings."))?;
        Ok(all.iter().filter(|one| !text(one, "locale").is_empty()).take(300).map(|one| json!([one["locale"], kit::line(text(one, "name"))])).collect())
    }
}

impl App for Zendesk {
    fn home(&self, _: &Value) -> Value {
        json!({"server": true, "locales": []})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let host = center(payload)?;
        screen["rows"] = json!([]);
        screen["next"] = Value::Null;
        let empty = text(screen, "query").trim().is_empty();
        if array(&screen["locales"]).is_empty() {
            match Self::locales(&host).await {
                Ok(locales) => {
                    let known = |wanted: &str| array(&locales).iter().any(|one| one[0] == wanted);
                    let before = kit::remembered(ctx, LANGUAGE).await.filter(|wanted| known(wanted));
                    screen["locale"] = before.map_or(locales[0][0].clone(), Value::String);
                    screen["locales"] = locales;
                }
                // Searching works without the list; before a search it tells whether the address is right.
                Err(fault) if empty => return Err(fault),
                Err(_) => {}
            }
        }
        if !empty {
            let (rows, next) = Self::search(&host, screen, 1).await?;
            screen["rows"] = json!(rows);
            screen["next"] = next;
        }
        Ok(())
    }

    async fn more(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (rows, next) = Self::search(&center(payload)?, screen, screen["next"].as_u64().unwrap_or(1)).await?;
        let known = array(&screen["rows"]).to_vec();
        let new = rows.into_iter().filter(|row| !known.iter().any(|old| old["id"] == row["id"]));
        screen["rows"] = known.iter().cloned().chain(new).collect();
        screen["next"] = next;
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let locales: Vec<(String, String)> = array(&screen["locales"]).iter().filter_map(|one| Some((one[0].as_str()?.to_owned(), one[1].as_str()?.to_owned()))).collect();
        let choice = Choice { tooltip: "Language", key: "locale", selected: text(screen, "locale"), reload: true, keep: Some(LANGUAGE) };
        (!locales.is_empty()).then(|| choice.build(view, &locales))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let found = array(&screen["rows"]);
        let room = kit::room(found.len());
        let rows: Vec<Value> = found
            .iter()
            .map(|article| {
                let url = text(article, "url");
                let actions = vec![view.action("Open in Browser", "open", url), kit::copy(view, "Copy Link", url, "Link Copied"), view.action("Paste Link", "paste", url)];
                kit::key(view, ".");
                let mut row = Row { id: text(article, "id"), title: text(article, "title"), icon: kit::glyph("📄"), actions, ..Row::default() }.build();
                kit::aside(&mut row, &kit::plain(text(article, "body"), room), &[]);
                row
            })
            .collect();
        let mut props = kit::searched("Search for an article", screen, !screen["next"].is_null());
        props["isShowingDetail"] = json!(!rows.is_empty());
        let (title, message) = if text(screen, "query").trim().is_empty() { ("Start Typing to Search", "") } else { ("No Results", "No article matches in the chosen language.") };
        let again = [kit::refresh(view)];
        Page::new("Support Center", kit::list(kit::rows_or(rows, title, message, &again), props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Zendesk, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn articles_become_markdown() {
        let answer = json!({"results": [
            {"id": 1, "title": "Как войти\u{202e}", "html_url": "https://help.example.com/hc/1", "body": "<h2>Шаг</h2><p>Click <b>here</b> <script>x</script><img src=\"/i.png\"></p>"},
            {"id": 2, "title": "Empty", "html_url": "https://help.example.com/hc/2", "body": null},
            {"id": 3, "title": "Bad", "html_url": "javascript:alert(1)", "body": "x"},
        ]});
        let found = articles("help.example.com", &answer, 1000).await.unwrap();
        assert_eq!(found[0], json!({"id": "1", "url": "https://help.example.com/hc/1", "title": "Как войти", "body": "## Шаг\n\nClick **here**\n\n![](https://help.example.com/i.png)"}));
        assert_eq!(found[1]["body"], "This article has no text.");
        assert_eq!(found.len(), 2);
    }
}
