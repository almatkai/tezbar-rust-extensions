//! The saved questions of a Metabase server.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LIMIT: usize = 32 * 1024 * 1024;

struct Metabase {
    /// Without a slash at the end.
    server: Option<String>,
    key: String,
}

/// The server may run below a path, for example `https://example.com/metabase`.
fn server(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(&web::safe_link(raw)?).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.as_str().trim_end_matches('/').to_owned())
}

/// What the list needs of a question. Full questions also contain their queries.
fn brief(card: &Value) -> Value {
    json!({
        "id": kit::id(&card["id"]),
        "name": ui::clean_line(text(card, "name"), 300),
        "description": ui::clean_line(text(card, "description"), 500),
        "display": text(card, "display"),
        "creator": ui::clean_line(text(&card["creator"], "first_name"), 100),
        "updated": text(card, "updated_at"),
    })
}

fn symbol(display: &str) -> Value {
    kit::icon(match display {
        "bar" => "bar-chart",
        "table" => "list",
        "scalar" => "hashtag",
        "line" => "line-chart",
        "pie" => "pie-chart",
        _ => "question",
    }, "blue")
}

impl App for Metabase {
    fn home(&self, _: &Value) -> Value {
        kit::listing("questions", json!({}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let Some(server) = &self.server else {
            return Err(Fault::setup("Metabase URL Needed", "Enter the address of your Metabase server in the extension settings. It starts with https:// or http://.", None));
        };
        if self.key.is_empty() {
            return Err(Fault::setup("API Token Needed", "Create an API key in Metabase under Admin settings, Authentication, API keys, and enter it in the extension settings.", None));
        }
        let url = format!("{server}/api/card");
        let reply = kit::read(|| web::Request::get(&url).header("x-api-key", &self.key).allow_http().limit(LIMIT).timeout(15)).await?;
        if matches!(reply.status, 401 | 403) {
            return Err(Fault::setup("Not Signed In", "Metabase did not accept the API token. Check it in the extension settings.", None));
        }
        if reply.status == 404 || (300..400).contains(&reply.status) {
            return Err(Fault::setup("No Metabase Here", "The address in the extension settings answers, but not like a Metabase server. Check it.", None));
        }
        let cards = kit::judge(reply, "Metabase")?;
        let Some(cards) = cards.as_array() else {
            return Err(Fault::titled("Unreadable Answer", "Metabase sent something other than a list of questions."));
        };
        screen["rows"] = cards.iter().map(brief).filter(|card| !text(card, "id").is_empty()).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let words = |card: &&Value| format!("{}\n{}\n{}", text(card, "name"), text(card, "description"), text(card, "creator"));
        let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter(), words);
        let server = self.server.as_deref().unwrap_or_default();
        let mut rows = vec![];
        for card in found {
            let (id, name) = (text(card, "id"), text(card, "name"));
            let url = format!("{server}/question/{}", tezbar_extension_sdk::encode_component(id));
            let mut actions = vec![];
            kit::link(view, &mut actions, "Open in Browser", &url);
            actions.push(view.action("Create Quicklink", "quicklink", json!({"name": name, "link": url})));
            actions.push(kit::copy(view, "Copy ID", id, "ID Copied"));
            actions.push(kit::refresh(view));
            rows.push(Row {
                id,
                title: name,
                subtitle: text(card, "description"),
                icon: symbol(text(card, "display")),
                accessories: vec![kit::note(text(card, "creator")), kit::note(kit::moment(text(card, "updated"), kit::DAY))],
                actions,
            }
            .build());
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            rows.push(kit::nothing(screen, "No Questions", "This Metabase server has no saved questions you can see.", &ids));
        }
        Page::new("Search Questions", kit::searchable(screen, "Search questions...", hidden, rows))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb != "quicklink" {
            return Ok(After::Redraw);
        }
        let name = if text(&data, "name").is_empty() { "Metabase Question" } else { text(&data, "name") };
        let reply = ctx.host("host.quicklinks.create", json!({"link": data["link"], "name": name})).await?;
        Ok(if reply["status"] == "created" { After::Said("Quicklink Created".into(), name.into()) } else { After::Stay })
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Metabase { server: server(text(preferences, "instanceUrl").trim()), key: text(preferences, "apiToken").trim().to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_servers() {
        assert_eq!(server("https://m.example/").as_deref(), Some("https://m.example"));
        assert_eq!(server("http://10.0.0.5:3000/bi/?x=1#y").as_deref(), Some("http://10.0.0.5:3000/bi"));
        for bad in ["", "m.example", "ftp://m.example", "https://a:b@m.example", "мир"] {
            assert_eq!(server(bad), None, "{bad}");
        }
    }

    #[test]
    fn questions_are_read_with_gaps() {
        let card = brief(&json!({"id": 7, "name": "Продажи 😀", "description": null, "creator": null, "dataset_query": {"secret": 1}}));
        assert_eq!((text(&card, "id"), text(&card, "name"), text(&card, "creator")), ("7", "Продажи 😀", ""));
        assert!(!card.to_string().contains("secret"));
        assert_eq!(text(&brief(&json!("odd")), "id"), "");
    }
}
