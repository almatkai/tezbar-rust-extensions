//! Gotify: the messages of one server, newest first. New ones are fetched while the list is open.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, text, After, App, Fault, Page, Row, View},
};
use chrono::Utc;
use regex::RegexBuilder;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const NAME: &str = "Gotify";
const POLL: u64 = 10_000;

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let base = api::address(text(preferences, "endpoint"), NAME)?;
    let token = api::key(preferences, "token", NAME, "client token")?;
    Ok(Api::new(NAME, base, "X-Gotify-Key", token))
}

struct Gotify {
    api: Result<Api, Fault>,
}

/// A sender can name the part of its message that matters.
fn extract(message: &str, pattern: &str) -> Option<String> {
    if pattern.is_empty() || pattern.len() > 1_000 {
        return None;
    }
    let regex = RegexBuilder::new(pattern).size_limit(1 << 20).build().ok()?;
    regex.find(message).map(|found| found.as_str().to_owned()).filter(|part| !part.is_empty())
}

/// The part to show: the extracted one or the whole message.
fn body(message: &Value) -> String {
    let whole = text(message, "message");
    extract(whole, text(&message["extras"], "metadata::extract::regex")).unwrap_or_else(|| whole.to_owned())
}

fn markdown(message: &Value) -> String {
    let extras = &message["extras"];
    let shown = ui::bounded(&body(message), 40_000);
    // Gotify says which messages are Markdown. The others keep their characters and line breaks.
    let mut markdown = if text(&extras["client::display"], "contentType").starts_with("text/markdown") {
        shown
    } else {
        ui::escape_markdown(&shown).replace('\n', "  \n")
    };
    let image = web::safe_link(text(&extras["client::notification"], "bigImageUrl")).filter(|url| url.starts_with("https://"));
    if let Some(image) = image {
        markdown.push_str(&format!("\n\n![]({})", image.replace('(', "%28").replace(')', "%29")));
    }
    markdown
}

fn number(message: &Value) -> u64 {
    message["id"].as_u64().unwrap_or(0)
}

/// Puts the newest page over what is already there and returns the ids that were not there before.
fn merge(old: &[Value], page: Vec<Value>, last: u64) -> (Vec<Value>, Vec<u64>) {
    let fresh = page.iter().map(number).filter(|id| *id > last).collect();
    let oldest = page.iter().map(number).min().unwrap_or(0);
    let mut rows = page;
    rows.extend(old.iter().filter(|m| number(m) < oldest).cloned());
    (rows, fresh)
}

impl Gotify {
    fn row(&self, screen: &Value, message: &Value, view: &mut View) -> Value {
        let key = id(&message["id"]);
        let extras = &message["extras"];
        let app = app_name(screen, &message["appid"]);
        let shown = body(message);
        let new = array(&screen["new"]).contains(&message["id"]);
        let mut actions = vec![kit::copy(view, "Copy Message", &shown, "Message copied")];
        if new {
            actions.push(view.action("Mark as Read", "read", message["id"].clone()));
        }
        let link = text(&extras["client::notification"]["click"], "url");
        if web::safe_link(link).is_some() {
            actions.push(view.action("Open Link", "open", link));
            kit::key(view, "o");
        }
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Delete Message", "delete", message["id"].clone()));
        actions.push(kit::danger(view, "Delete All Messages", "delete-all", Value::Null));
        let first_line = shown.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let title = Some(text(message, "title")).filter(|t| !t.trim().is_empty()).unwrap_or(first_line);
        let mut item = Row {
            id: &key,
            title,
            subtitle: app,
            icon: kit::icon("bell-16", if new { "blue" } else { "secondaryText" }),
            accessories: vec![kit::tag(if new { "New" } else { "" }, "blue")],
            actions,
            ..Row::default()
        }
        .build();
        let whole = text(message, "message");
        let mut rows = vec![
            ("From", app.to_owned()),
            ("Date", kit::since(text(message, "date"), Utc::now())),
            ("Priority", id(&message["priority"])),
            ("Original", if whole == shown { String::new() } else { whole.to_owned() }),
        ];
        rows.extend(extras.as_object().into_iter().flatten().take(30).map(|(name, value)| (name.as_str(), value.to_string())));
        kit::aside(&mut item, &markdown(message), &rows);
        item
    }
}

fn app_name<'a>(screen: &'a Value, app: &Value) -> &'a str {
    array(&screen["apps"]).iter().find(|a| a["id"] == *app).map(|a| text(a, "name")).unwrap_or_default()
}

/// The path of the messages of the chosen application, or of all.
fn path(app: &str) -> String {
    if app.is_empty() { "message".into() } else { format!("application/{}/message", segment(app)) }
}

impl App for Gotify {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        if screen["app"].is_null() {
            screen["app"] = json!(kit::remembered(ctx, "app").await);
        }
        let auto = screen["auto"] == true;
        if screen["appending"] != true && !(auto && screen["apps"].is_array()) {
            let apps = api.get("application").await?;
            let apps = apps.as_array().ok_or_else(|| Fault::from("This does not look like a Gotify server. Check the address in the settings."))?;
            // The answer also holds the token of every application.
            screen["apps"] = apps.iter().map(|a| json!({"id": a["id"], "name": a["name"]})).collect();
            if !apps.iter().any(|a| id(&a["id"]) == text(screen, "app")) {
                screen["app"] = json!("");
            }
        }
        let route = path(text(screen, "app"));
        let oldest = array(&screen["rows"]).last().map(number).filter(|_| screen["appending"] == true).unwrap_or(0);
        let mut answer = api.get(&format!("{route}?since={oldest}")).await?;
        let Some(Value::Array(page)) = answer.get_mut("messages").map(Value::take) else {
            return Err("Gotify did not send a list of messages.".into());
        };
        let paging = &answer["paging"];
        let (limit, size) = (paging["limit"].as_u64().unwrap_or(0), paging["size"].as_u64().unwrap_or(0));
        let more = limit > 0 && size >= limit;
        if screen["appending"] == true {
            screen["more"] = json!(more);
            kit::collect(screen, page);
            return Ok(());
        }
        let known = array(&screen["rows"]).iter().map(number).max();
        // Only a later look at the same list can tell what is new.
        let (rows, fresh) = merge(if auto { array(&screen["rows"]) } else { &[] }, page, known.unwrap_or(u64::MAX));
        if !(auto && known.is_some()) {
            screen["more"] = json!(more);
        }
        let mut new = array(&screen["new"]).to_vec();
        if screen["of"] == screen["app"] {
            new.extend(fresh.into_iter().map(Value::from));
        }
        screen["of"] = screen["app"].clone();
        screen["new"] = Value::Array(new);
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |m| {
            format!("{} {} {} {}", text(m, "title"), text(m, "message"), text(&m["extras"], "metadata::type"), app_name(screen, &m["appid"]))
        });
        let rows: Vec<Value> = window.rows.iter().map(|m| self.row(screen, m, view)).collect();
        let apps: Vec<(String, &str)> = array(&screen["apps"]).iter().map(|a| (id(&a["id"]), text(a, "name"))).collect();
        let mut options = vec![("", "All Applications")];
        options.extend(apps.iter().map(|(id, name)| (id.as_str(), *name)));
        let accessory = kit::choice(view, "Application", "app", text(screen, "app"), "app", &options);
        let mut extra = json!({"searchBarAccessory": accessory});
        let children = if window.is_empty() {
            let ids = [kit::refresh(view)];
            vec![window.nothing("No Messages", "New messages appear here by themselves.", &ids)]
        } else {
            extra["isShowingDetail"] = json!(true);
            rows
        };
        Page { poll: Some(POLL), ..Page::new("Messages", window.list("Search messages", children, extra)) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        match verb {
            "app" => {
                screen["app"] = json!(text(&payload["formValues"], "value"));
                kit::remember(ctx, "app", &screen["app"]).await;
                screen["rows"] = json!([]);
                Ok(After::Reload)
            }
            "read" => {
                if let Some(new) = screen["new"].as_array_mut() {
                    new.retain(|id| *id != data);
                }
                Ok(After::Redraw)
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete this message?", "It is removed from the server for all your devices.", "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &format!("message/{}", segment(&id(&data))), None).await?;
                Ok(After::Changed("Message deleted".into(), String::new()))
            }
            "delete-all" => {
                let app = array(&screen["apps"]).iter().find(|a| id(&a["id"]) == text(screen, "app"));
                let whose = app.map_or_else(|| "all applications".to_owned(), |a| text(a, "name").to_owned());
                if !kit::confirm(ctx, &format!("Delete all messages of {whose}?"), "This cannot be undone.", "Delete All").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &path(text(screen, "app")), None).await?;
                Ok(After::Changed("Messages deleted".into(), format!("All messages of {whose}")))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Gotify { api: connect(&payload["preferences"]) }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sender_can_pick_the_part_that_matters() {
        assert_eq!(extract("Ваш код 123456, не говорите", r"\d{6}").as_deref(), Some("123456"));
        for pattern in ["", "(", "x{1000}{1000}{1000}", "нет", "a*"] {
            assert_eq!(extract("bbb", pattern), None, "{pattern}");
        }
        let message = json!({"message": "code 42", "extras": {"metadata::extract::regex": "\\d+"}});
        assert_eq!((body(&message), body(&json!({"message": "a"}))), ("42".into(), "a".into()));
    }

    #[test]
    fn only_markdown_messages_are_markdown() {
        assert!(!markdown(&json!({"message": "# a\n[b](c)"})).starts_with("# "));
        assert_eq!(markdown(&json!({"message": "# a", "extras": {"client::display": {"contentType": "text/markdown"}}})), "# a");
        let image = |url: &str| markdown(&json!({"message": "", "extras": {"client::notification": {"bigImageUrl": url}}}));
        assert_eq!(image("https://a.example/x(1).png"), "\n\n![](https://a.example/x%281%29.png)");
        assert_eq!(image("http://a.example/x.png") + &image("file:///c"), "");
    }

    #[test]
    fn a_refresh_keeps_older_pages_and_finds_new_messages() {
        let ids = |rows: &[u64]| rows.iter().map(|id| json!({"id": id})).collect::<Vec<_>>();
        let (rows, fresh) = merge(&ids(&[5, 4, 3, 2]), ids(&[7, 5, 4]), 5);
        assert_eq!((rows, fresh), (ids(&[7, 5, 4, 3, 2]), vec![7]));
        assert_eq!(merge(&ids(&[5]), vec![], 5).0.len(), 0);
    }
}
