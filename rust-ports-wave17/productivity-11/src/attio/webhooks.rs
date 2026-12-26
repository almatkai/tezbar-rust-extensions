//! Webhooks: addresses that Attio calls when something happens.
use super::api::{self, Client};
use super::export;
use super::value;
use crate::kit::{self, array, text, After, Errors, Fault, Page, Row, View};
use crate::net::part;
use chrono::Local;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::ExtensionContext;

/// The events that Attio can report.
const EVENTS: [&str; 27] = [
    "call-recording.created",
    "comment.created",
    "comment.deleted",
    "comment.resolved",
    "comment.unresolved",
    "list-attribute.created",
    "list-attribute.updated",
    "list-entry.created",
    "list-entry.deleted",
    "list-entry.updated",
    "list.created",
    "list.deleted",
    "list.updated",
    "note-content.updated",
    "note.created",
    "note.deleted",
    "note.updated",
    "object-attribute.created",
    "object-attribute.updated",
    "record.created",
    "record.deleted",
    "record.merged",
    "record.updated",
    "task.created",
    "task.deleted",
    "task.updated",
    "workspace-member.created",
];

fn is_target(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some())
}

/// The host and the last part of the path, which are enough to tell webhooks apart.
fn compact(raw: &str) -> String {
    let Ok(url) = url::Url::parse(raw) else { return kit::line(raw) };
    let host = url.host_str().unwrap_or_default();
    let parts: Vec<&str> = url.path().split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        [] => host.to_owned(),
        [one] => format!("{host}/{one}"),
        [.., last] => format!("{host}/…/{last}"),
    }
}

/// The kinds of events of a webhook, each once.
fn events(webhook: &Value) -> Vec<&str> {
    let mut found: Vec<&str> = vec![];
    for event in array(&webhook["subscriptions"]).iter().map(|one| text(one, "event_type")) {
        if !event.is_empty() && !found.contains(&event) {
            found.push(event);
        }
    }
    found
}

/// The subscriptions for the chosen events. Those that exist keep the filters that they got in Attio.
fn subscriptions(webhook: &Value, chosen: &[String]) -> Vec<Value> {
    let mut list = vec![];
    for event in chosen {
        let old: Vec<Value> = array(&webhook["subscriptions"]).iter().filter(|one| one["event_type"] == **event).map(|one| json!({"event_type": event, "filter": one["filter"]})).collect();
        if old.is_empty() {
            list.push(json!({"event_type": event, "filter": null}));
        }
        list.extend(old);
    }
    list
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    match text(screen, "kind") {
        "secret" => return Ok(()),
        "webhook" => return Client::open(payload, api::CHANGE_WEBHOOKS).await.map(drop),
        _ => {}
    }
    let client = Client::open(payload, api::WEBHOOKS).await?;
    if screen["panel"].is_null() {
        screen["panel"] = json!(kit::remembered(ctx, "attio-webhooks-panel").await.as_deref() != Some("off"));
    }
    screen["rows"] = json!(client.list("webhooks?limit=100").await?);
    screen["may"] = json!(client.may(api::CHANGE_WEBHOOKS));
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "kind") {
        "secret" => return secret(screen, view),
        "webhook" => return form(screen, view),
        _ => {}
    }
    let mut shared = vec![];
    if screen["may"] == true {
        shared.push(view.action("New Webhook", "push", json!({"kind": "webhook"})));
        kit::key(view, "n");
    }
    shared.push(view.action("Toggle Sidebar", "panel", Value::Null));
    kit::key(view, "d");
    shared.push(kit::refresh(view));
    let (found, more) = kit::matching(screen, |one| format!("{} {}", text(one, "target_url"), events(one).join(" ")));
    let panel = screen["panel"] == true && !found.is_empty();
    let row = |webhook: &Value| {
        let (id, target, status) = (text(&webhook["id"], "webhook_id"), text(webhook, "target_url"), text(webhook, "status"));
        let mut ids = vec![];
        if screen["may"] == true {
            ids.push(view.action("Edit Webhook", "push", json!({"kind": "webhook", "webhook": webhook})));
            kit::key(view, "e");
        }
        ids.push(kit::copy(view, "Copy Webhook ID", id, "Webhook ID Copied"));
        ids.push(kit::copy(view, "Copy Target URL", target, "Target URL Copied"));
        if screen["may"] == true {
            ids.push(kit::danger(view, "Delete Webhook…", "delete", json!({"id": id, "target": target})));
        }
        ids.extend(shared.iter().cloned());
        let color = match status {
            "active" => "green",
            "degraded" => "orange",
            _ => "#8e8e93",
        };
        let events = events(webhook);
        let created = value::moment(text(webhook, "created_at"), Local::now());
        let accessories = if panel { vec![] } else { vec![kit::note(created.as_str()), kit::tag(kit::line(status), color)] };
        let subtitle = if panel { String::new() } else { kit::count(array(&webhook["subscriptions"]).len(), "event") };
        let mut row = Row { id, title: &compact(target), subtitle: &subtitle, icon: kit::glyph("🔌"), accessories, actions: ids }.build();
        if panel {
            let facts = [kit::fact("Target URL", target), kit::fact("Status", status), kit::fact("Created", created), kit::fact("Subscriptions", events.join(", "))];
            kit::aside(&mut row, "", &facts);
        }
        row
    };
    let rows = found.into_iter().map(row).collect();
    let rows = kit::rows_or(rows, "No Webhooks", "Send events of Attio to an address of your own.", &shared);
    let mut props = kit::searched("Search webhooks", screen, more);
    props["isShowingDetail"] = json!(panel);
    Page::new("Webhooks", kit::list(rows, props))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let webhook = &screen["webhook"];
    let known = webhook.is_object();
    let actions = vec![view.submit(if known { "Save Changes" } else { "Create Webhook" }, "save", Value::Null)];
    let now = events(webhook);
    let mut options: Vec<[&str; 2]> = EVENTS.map(|event| [event, event]).to_vec();
    options.extend(now.iter().filter(|event| !EVENTS.contains(event)).map(|event| [*event, *event]));
    let fields = vec![
        kit::input("target", "Target URL", screen, text(webhook, "target_url"), "https://example.com/webhook"),
        kit::field("TagPicker", "events", "Events", screen, json!(now), json!({"options": options})),
    ];
    Page::new(if known { "Edit Webhook" } else { "New Webhook" }, kit::form(fields, actions))
}

/// The secret with which calls are signed. Attio tells it only once.
fn secret(screen: &Value, view: &mut View) -> Page {
    let mut actions = vec![kit::copy(view, "Copy Secret", text(screen, "secret"), "Secret Copied"), view.action("Save Secret to File", "keep", Value::Null)];
    if screen["saved"].is_string() {
        actions.push(view.action("Show Saved File in Folder", "reveal", screen["saved"].clone()));
    }
    actions.push(view.action("Done", "back", Value::Null));
    let fields = vec![
        kit::describe("Webhook Created", "Keep the signing secret now. Attio shows it only once, and it cannot be found out later."),
        kit::describe("Signing Secret", text(screen, "secret")),
        kit::describe("Target URL", &kit::line(text(screen, "target"))),
    ];
    Page::new("Webhook Created", kit::form(fields, actions))
}

async fn save(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let target = kit::entry(payload, "target").to_owned();
    let mut chosen = kit::entries(payload, "events");
    chosen.sort();
    chosen.dedup();
    let mut errors = Errors::new();
    if !is_target(&target) {
        errors.push(("target".into(), "Enter a full address that starts with https://".into()));
    }
    if chosen.is_empty() {
        errors.push(("events".into(), "Choose at least one event".into()));
    }
    kit::check(screen, errors)?;
    let webhook = screen["webhook"].clone();
    let list = subscriptions(&webhook, &chosen);
    let client = Client::open(payload, api::CHANGE_WEBHOOKS).await?;
    if !webhook.is_object() {
        let made = client.send("POST", "webhooks", Some(json!({"data": {"target_url": target, "subscriptions": list}}))).await?;
        let secret = text(&made, "secret");
        if secret.is_empty() {
            return Ok(After::DonePartly("Webhook Created Without a Secret".into(), "Attio did not send the signing secret.".into()));
        }
        // The form gives way to the secret, so going back leads to the list.
        screen["kind"] = json!("secret");
        screen["secret"] = json!(kit::line(secret));
        screen["target"] = json!(target);
        screen["id"] = made["id"]["webhook_id"].clone();
        return Ok(After::Changed("Webhook Created".into(), "Keep the signing secret now.".into()));
    }
    let mut changes = Map::new();
    if target != text(&webhook, "target_url") {
        changes.insert("target_url".into(), json!(target));
    }
    let mut before = events(&webhook);
    before.sort_unstable();
    if before != chosen {
        changes.insert("subscriptions".into(), json!(list));
    }
    if changes.is_empty() {
        return Ok(After::Done("Nothing Changed".into(), compact(&target)));
    }
    client.send("PATCH", &format!("webhooks/{}", part(text(&webhook["id"], "webhook_id"))), Some(json!({"data": changes}))).await?;
    Ok(After::Done("Webhook Updated".into(), compact(&target)))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "save" => save(payload, screen).await,
        "panel" => {
            let on = screen["panel"] != true;
            kit::remember(ctx, "attio-webhooks-panel", json!(if on { "on" } else { "off" })).await?;
            screen["panel"] = json!(on);
            Ok(After::Redraw)
        }
        "keep" => {
            let host = url::Url::parse(text(screen, "target")).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
            let name = format!("attio_webhook_{}_{}", export::file_part(&host), export::file_part(&value::short(text(screen, "id"))));
            let path = export::write(&name, "txt", &format!("{}\n", text(screen, "secret"))).await?;
            screen["saved"] = json!(path);
            Ok(After::Said("Secret Saved".into(), path))
        }
        "delete" => {
            let target = kit::line(text(&data, "target"));
            if !kit::confirm(ctx, "Delete This Webhook?", &format!("{target}\n\nThe service at this address will get no more events from Attio. This cannot be undone."), "Delete").await? {
                return Ok(After::Stay);
            }
            let client = Client::open(payload, api::CHANGE_WEBHOOKS).await?;
            client.send("DELETE", &format!("webhooks/{}", part(text(&data, "id"))), None).await?;
            screen["rows"] = array(&screen["rows"]).iter().filter(|one| one["id"]["webhook_id"] != data["id"]).cloned().collect();
            Ok(After::Said("Webhook Deleted".into(), target))
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_targets() {
        assert!(is_target("https://example.com/x"));
        for bad in ["", "http://example.com", "example.com", "javascript:alert(1)"] {
            assert!(!is_target(bad), "{bad}");
        }
        assert_eq!([compact("https://a.com"), compact("https://a.com/x/"), compact("https://a.com/x/y/z")], ["a.com", "a.com/x", "a.com/…/z"]);
    }

    #[test]
    fn filters_survive_a_change_of_events() {
        let webhook = json!({"subscriptions": [{"event_type": "task.created", "filter": {"a": 1}}, {"event_type": "task.created", "filter": {"a": 2}}, {"event_type": "note.created", "filter": null}]});
        assert_eq!(events(&webhook), ["task.created", "note.created"]);
        let list = subscriptions(&webhook, &["record.created".into(), "task.created".into()]);
        assert_eq!(json!(list), json!([{"event_type": "record.created", "filter": null}, {"event_type": "task.created", "filter": {"a": 1}}, {"event_type": "task.created", "filter": {"a": 2}}]));
    }
}
