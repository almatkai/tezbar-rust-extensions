//! Opsgenie: alerts and incidents, found with the search language of Opsgenie.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, note, tag, text, After, App, Fault, Page, Row, View},
};
use chrono::{SecondsFormat, TimeDelta, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SNOOZE: [(&str, i64); 3] = [("1 Hour", 1), ("1 Day", 24), ("1 Week", 168)];

struct Opsgenie<'a> {
    api: Result<Api, Fault>,
    site: String,
    user: String,
    command: &'a str,
}

fn color(priority: &str) -> &'static str {
    match priority {
        "P1" => "red",
        "P2" => "orange",
        "P3" => "yellow",
        "P4" => "green",
        _ => "blue",
    }
}

fn state(item: &Value) -> &'static str {
    if text(item, "status") == "closed" {
        "Closed"
    } else if item["snoozed"] == true {
        "Snoozed"
    } else if item["acknowledged"] == true {
        "Acknowledged"
    } else {
        "Open"
    }
}

/// What an action does: question, button, success message.
fn wording(verb: &str) -> (&'static str, &'static str, &'static str) {
    match verb {
        "acknowledge" => ("Acknowledge this alert?", "Acknowledge", "Alert acknowledged"),
        "unacknowledge" => ("Remove the acknowledgement?", "Unacknowledge", "Acknowledgement removed"),
        "close" => ("Close this alert?", "Close Alert", "Alert closed"),
        _ => ("Snooze this alert?", "Snooze", "Alert snoozed"),
    }
}

impl Opsgenie<'_> {
    fn row(&self, item: &Value, view: &mut View) -> Value {
        let (id, message, alerts) = (text(item, "id"), text(item, "message"), self.command == "alerts");
        let kind = if alerts { "alert" } else { "incident" };
        let url = format!("{}/{kind}/detail/{}/details", self.site, segment(id));
        let mut actions = vec![view.action("Open in Browser", "open", url.as_str())];
        let closed = text(item, "status") == "closed";
        if alerts && !closed {
            let data = |hours: i64| json!({"id": id, "message": message, "hours": hours});
            let verb = if item["acknowledged"] == true { "unacknowledge" } else { "acknowledge" };
            actions.push(view.action(wording(verb).1, verb, data(0)));
            for (name, hours) in SNOOZE {
                actions.push(view.action(&format!("Snooze for {name}"), "snooze", data(hours)));
            }
            actions.push(kit::danger(view, "Close Alert", "close", data(0)));
        }
        actions.push(kit::copy(view, "Copy URL", &url, "URL copied"));
        actions.push(kit::refresh(view));
        let priority = text(item, "priority");
        let mut accessories: Vec<Value> = array(&item["tags"]).iter().take(4).map(|t| tag(t.as_str().unwrap_or_default(), "secondaryText")).collect();
        accessories.push(tag(priority, color(priority)));
        accessories.push(note(kit::stamp(text(item, "createdAt"))));
        let icon = kit::icon(if closed { "checkmark" } else { "warning" }, color(priority));
        Row { id, title: message, subtitle: state(item), icon, accessories, actions, ..Row::default() }.build()
    }
}

impl App for Opsgenie<'_> {
    fn home(&self, payload: &Value) -> Value {
        let field = if self.command == "alerts" { "alertsQuery" } else { "incidentsQuery" };
        json!({"kind": "", "query": ui::clean_line(text(&payload["preferences"], field), 300)})
    }

    fn searches(&self, _screen: &Value) -> bool {
        true
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let offset = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
        let path = if self.command == "alerts" { "v2/alerts" } else { "v1/incidents" };
        let query = segment(text(screen, "query"));
        let answer = api.get(&format!("{path}?query={query}&limit=100&offset={offset}&sort=createdAt&order=desc")).await?;
        let rows = answer["data"].as_array().ok_or("Opsgenie sent something that is not a list.")?;
        let keep = |raw: &Value| json!({
            "id": raw["id"], "message": raw["message"], "status": raw["status"], "acknowledged": raw["acknowledged"], "snoozed": raw["snoozed"],
            "tags": raw["tags"], "createdAt": raw["createdAt"], "priority": raw["priority"],
        });
        screen["more"] = json!(answer["paging"]["next"].is_string() && !rows.is_empty());
        kit::collect(screen, rows.iter().map(keep).collect());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::found(screen);
        let alerts = self.command == "alerts";
        let title = if alerts { "Alerts" } else { "Incidents" };
        let children = if window.is_empty() {
            let mut actions = vec![kit::refresh(view)];
            let (head, body) = if text(screen, "query").is_empty() {
                (format!("No {title}"), "Opsgenie has nothing to show here.")
            } else {
                actions.insert(0, view.action(&format!("Show All {title}"), "all", Value::Null));
                (format!("No {title} Found"), "Nothing matches the search. It uses the search language of Opsgenie, for example \"status: open\".")
            };
            vec![ui::empty("List.EmptyView", &head, body, &actions)]
        } else {
            let rows: Vec<Value> = window.rows.iter().map(|item| self.row(item, view)).collect();
            vec![kit::section(title, window.total, rows)]
        };
        Page::new(title, window.list("Search, for example: status: open AND priority: P1", children, json!({})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "all" {
            screen["query"] = json!("");
            return Ok(After::Reload);
        }
        let (id, message) = (text(&data, "id"), ui::clean_line(text(&data, "message"), 300));
        let (question, button, said) = wording(verb);
        if !kit::confirm(ctx, question, &format!("\"{message}\"\n\nEveryone who gets this alert will see the change."), button).await? {
            return Ok(After::Stay);
        }
        let mut body = json!({"user": self.user, "source": "Tezbar"});
        if verb == "snooze" {
            let end = Utc::now() + TimeDelta::hours(data["hours"].as_i64().unwrap_or(1));
            body["endTime"] = json!(end.to_rfc3339_opts(SecondsFormat::Millis, true));
        }
        let api = self.api.as_ref().map_err(Clone::clone)?;
        api.write(Method::POST, &format!("v2/alerts/{}/{verb}", segment(id)), Some(body)).await?;
        // Opsgenie works on it in the background, so asking again now would show the old state.
        let row = screen["rows"].as_array_mut().and_then(|rows| rows.iter_mut().find(|r| text(r, "id") == id));
        if let Some(row) = row {
            match verb {
                "close" => row["status"] = json!("closed"),
                "snooze" => row["snoozed"] = json!(true),
                _ => row["acknowledged"] = json!(verb == "acknowledge"),
            }
        }
        Ok(After::Said(said.into(), message))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let site = api::address(text(preferences, "url"), "Opsgenie account");
    let connect = |base: &str| {
        let key = api::key(preferences, "apiKey", "Opsgenie", "API key", None)?;
        site.as_ref().map_err(Clone::clone)?;
        Ok(Api::new("Opsgenie", base, &key, vec![("Authorization", format!("GenieKey {key}")), ("Accept", "application/json".into())]))
    };
    // The key goes only to the two servers of Opsgenie.
    let api = connect(match text(preferences, "apiUrl") {
        "https://api.opsgenie.com" => "https://api.opsgenie.com",
        _ => "https://api.eu.opsgenie.com",
    });
    let user = text(preferences, "username").trim().to_owned();
    kit::serve(&Opsgenie { api, site: site.unwrap_or_default(), user, command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_that_matters_most_is_shown() {
        assert_eq!(state(&json!({"status": "closed", "acknowledged": true})), "Closed");
        assert_eq!(state(&json!({"status": "open", "acknowledged": true, "snoozed": true})), "Snoozed");
        assert_eq!(state(&json!({"status": "open", "acknowledged": true})), "Acknowledged");
        assert_eq!(state(&json!({})), "Open");
    }
}
