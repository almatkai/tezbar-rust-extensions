//! The user's SavvyCal scheduling links. API: https://savvycal.com/docs/api
use crate::kit::{self, icon, refresh, show, text, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;
use url::Url;

const API: &str = "https://api.savvycal.com/v1/links";
const SERVICE: &str = "SavvyCal";
/// Pages of links read at most; a page has about 20.
const PAGES: usize = 25;

struct Links;

fn token(payload: &Value) -> Result<&str, Fault> {
    kit::key(payload, "SavvycalToken")
        .ok_or_else(|| Fault::setup("No Access Token", "Create a personal access token in the developer settings of SavvyCal and put it into the settings of this extension."))
}

fn address(link: &Value) -> Option<String> {
    let (scope, slug) = (show(&link["scope"]["slug"]), show(&link["slug"]));
    if scope.is_empty() || slug.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://savvycal.com").ok()?;
    url.path_segments_mut().ok()?.extend([&scope, &slug]);
    Some(url.into())
}

fn compact(link: &Value) -> Value {
    let private = show(&link["private_name"]);
    let minutes: Vec<String> = kit::array(&link["durations"]).iter().map(show).filter(|n| !n.is_empty()).take(20).collect();
    json!({
        "id": show(&link["id"]), "name": if private.is_empty() { show(&link["name"]) } else { private },
        "url": address(link), "slug": show(&link["slug"]), "minutes": minutes.join(", "), "active": link["state"] == "active",
    })
}

async fn fetch(token: &str) -> Result<Vec<Value>, Fault> {
    let mut links = vec![];
    let mut after = String::new();
    for _ in 0..PAGES {
        let mut url = Url::parse(API).map_err(|_| "Invalid address")?;
        if !after.is_empty() {
            url.query_pairs_mut().append_pair("after", &after);
        }
        let page = kit::judge(&Request::get(url).bearer(token).send().await?, SERVICE)?;
        let entries = page["entries"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
        links.extend(entries.iter().map(compact));
        let next = text(&page["metadata"], "after");
        if next.is_empty() || next == after || entries.is_empty() {
            break;
        }
        after = next.to_owned();
    }
    Ok(links)
}

async fn toggle(ctx: &ExtensionContext, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (id, name, active) = (text(data, "id"), text(data, "name"), data["active"] == true);
    let (title, message, button) = if active {
        ("Turn this link off?", format!("Nobody can book a time with \"{name}\" until it is turned on again."), "Turn Off")
    } else {
        ("Turn this link on?", format!("People with the address of \"{name}\" can book times with you."), "Turn On")
    };
    if !kit::confirm(ctx, title, &message, button).await? {
        return Ok(After::Stay);
    }
    let mut url = Url::parse(API).map_err(|_| "Invalid address")?;
    url.path_segments_mut().map_err(|()| "Invalid address")?.extend([id, "toggle"]);
    let reply = Request::new(reqwest::Method::POST, url).bearer(token(payload)?).send().await;
    let reply = reply.map_err(|error| Fault::titled("Link May Have Changed", format!("{error} Refresh the list to see the state of the link.")))?;
    if !reply.ok() {
        let mut fault = kit::refused(reply.status, SERVICE);
        fault.message.push_str(" Turning links on and off needs an active plan.");
        return Err(fault);
    }
    let state = reply.json().map(|link| show(&link["state"])).unwrap_or_default();
    if state.is_empty() {
        return Ok(After::Reload);
    }
    for link in screen["links"].as_array_mut().into_iter().flatten().filter(|link| link["id"] == id) {
        link["active"] = json!(state == "active");
    }
    Ok(After::Said(format!("Link is now {state}")))
}

impl App for Links {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["links"] = json!(fetch(token(payload)?).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (links, more) = kit::visible(screen, kit::array(&screen["links"]).iter(), |link| format!("{} {}", show(&link["name"]), show(&link["slug"])));
        let mut rows: Vec<Value> = links
            .into_iter()
            .map(|link| {
                let active = link["active"] == true;
                let mut actions = vec![];
                if let Some(url) = link["url"].as_str() {
                    actions.push(kit::copy(view, "Copy URL to Clipboard", url, "Copied the link"));
                    actions.push(view.action("Paste URL in Place", "paste", url));
                    actions.push(kit::open(view, "Open in Browser", url));
                }
                let label = if active { "Turn Link Off" } else { "Turn Link On" };
                actions.push(view.action(label, "toggle", json!({"id": link["id"], "name": link["name"], "active": active})));
                actions.push(refresh(view));
                let minutes = text(link, "minutes");
                Row {
                    id: text(link, "id"),
                    title: text(link, "name"),
                    subtitle: text(link, "url"),
                    icon: icon("link", if active { "green" } else { "red" }),
                    extras: vec![if minutes.is_empty() { String::new() } else { format!("{minutes} min") }, if active { "Enabled" } else { "Disabled" }.into()],
                    actions,
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [refresh(view)];
            rows.push(if text(screen, "query").is_empty() {
                kit::nothing("No Scheduling Links", "Create a link on savvycal.com first.", &ids)
            } else {
                kit::nothing("No Matching Links", "Try another title.", &ids)
            });
        }
        ("Scheduling Links".into(), kit::list(rows, kit::props(screen, "Filter by link title...", more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "paste" => kit::paste(ctx, data.as_str().unwrap_or_default()).await?,
            "toggle" => return toggle(ctx, &data, payload, screen).await,
            _ => {}
        }
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Links, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_read_whatever_is_missing() {
        let link = compact(&json!({"id": "l1", "name": "Public", "private_name": "Встреча ☕", "durations": [15, 30], "scope": {"slug": "me"}, "slug": "a b/c", "state": "active"}));
        assert_eq!(link["name"], "Встреча ☕");
        assert_eq!(link["url"], "https://savvycal.com/me/a%20b%2Fc");
        assert_eq!((&link["minutes"], &link["active"]), (&json!("15, 30"), &json!(true)));
        let bare = compact(&json!({"name": "Public", "private_name": null, "scope": null}));
        assert_eq!((&bare["name"], &bare["url"], &bare["active"]), (&json!("Public"), &Value::Null, &json!(false)));
        assert!(compact(&json!([])).is_object());
    }
}
