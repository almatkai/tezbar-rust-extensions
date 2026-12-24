//! MailerSend: API quota, domains with their activity, webhooks and DNS records, templates,
//! API tokens and team users.
use crate::kit;
use chrono::Utc;
use kit::{array, confirm, copy, danger, light, note, plural, refresh, tag, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.mailersend.com/v1/";
const SITE: &str = "https://app.mailersend.com/";
const NO_KEY: &str = "Add your MailerSend API token in the extension settings.";
const DAY: i64 = 86_400;
/// The value the service uses, the title and the colour of each kind of activity.
const EVENTS: [(&str, &str, &str); 9] = [
    ("queued", "Queued", "secondary"),
    ("sent", "Sent", "blue"),
    ("delivered", "Delivered", "green"),
    ("soft_bounced", "Soft bounced", "orange"),
    ("hard_bounced", "Hard bounced", "red"),
    ("opened", "Opened", "purple"),
    ("clicked", "Clicked", "purple"),
    ("unsubscribed", "Unsubscribed", "orange"),
    ("spam_complaints", "Marked as spam", "red"),
];
const FULL: [&str; 12] = [
    "email_full", "domains_full", "activity_full", "analytics_full", "tokens_full", "webhooks_full", "templates_full",
    "suppressions_full", "sms_full", "email_verification_full", "inbounds_full", "recipients_full",
];
/// The records of a domain in the order the service explains them.
const RECORDS: [(&str, &str); 7] = [
    ("spf", "SPF"),
    ("dkim_ms1", "DKIM 1"),
    ("dkim_ms2", "DKIM 2"),
    ("dkim", "DKIM"),
    ("return_path", "Return path"),
    ("custom_tracking", "Tracking"),
    ("inbound_routing", "Inbound"),
];

struct MailerSend {
    token: Result<String, Fault>,
}

impl MailerSend {
    fn request(&self, method: Method, path: &str) -> Result<web::Request, Fault> {
        Ok(web::Request::new(method, format!("{API}{path}")).bearer(&self.token.clone()?).header("Accept", "application/json"))
    }

    fn secret(&self) -> &str {
        self.token.as_deref().unwrap_or_default()
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        kit::read(self.request(Method::GET, path)?, self.secret()).await
    }

    async fn put(&self, path: &str, body: Value) -> Result<Value, Fault> {
        kit::write(self.request(Method::PUT, path)?.body(web::Body::Json(body)), self.secret()).await
    }

    /// One page of a list, added to the screen.
    async fn page(&self, path: &str, screen: &mut Value) -> Result<(), Fault> {
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let sign = if path.contains('?') { '&' } else { '?' };
        let mut data = self.get(&format!("{path}{sign}page={page}&limit=100")).await?;
        let mut found = kit::rows(&mut data["data"])?;
        // The signing secret of a webhook is not needed here.
        for row in &mut found {
            if let Some(row) = row.as_object_mut() {
                row.remove("secret");
            }
        }
        screen["page"] = json!(page);
        screen["more"] = json!(data["links"]["next"].is_string());
        kit::collect(screen, found);
        Ok(())
    }

    async fn quota(&self) -> Result<String, Fault> {
        let quota = self.get("api-quota").await?;
        let (Some(total), Some(left)) = (quota["quota"].as_i64(), quota["remaining"].as_i64()) else {
            return Err("MailerSend answered in a format this extension does not know".into());
        };
        let reset = kit::stamp(text(&quota, "reset"));
        let reset = if reset.is_empty() { reset } else { format!(", resets {reset}") };
        Ok(format!("{left} of {total} API requests left{reset}"))
    }
}

fn scopes(token: &Value) -> &'static str {
    let scopes: Vec<&str> = array(&token["scopes"]).iter().filter_map(Value::as_str).collect();
    match scopes.as_slice() {
        ["email_full"] => "Sending access",
        all if FULL.iter().all(|scope| all.contains(scope)) => "Full access",
        _ => "Custom access",
    }
}

fn part(id: &Value) -> String {
    sdk::encode_component(&kit::id(id))
}

impl App for MailerSend {
    fn home(&self, command: &str) -> Value {
        json!({"kind": command})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let domain = part(&screen["domain"]["id"]);
        match text(screen, "kind") {
            "domains" => self.page("domains", screen).await,
            "templates" => self.page("templates", screen).await,
            "tokens" => self.page("token", screen).await,
            "users" => self.page("users", screen).await,
            "webhooks" => self.page(&format!("webhooks?domain_id={domain}"), screen).await,
            "activity" => {
                // Later pages have to look at the same day, or rows would shift between them.
                if screen["appending"] != true || !screen["until"].is_i64() {
                    screen["until"] = json!(Utc::now().timestamp());
                }
                let until = screen["until"].as_i64().unwrap_or_default();
                let mut path = format!("activity/{domain}?date_from={}&date_to={until}", until - DAY);
                if let Some(event) = EVENTS.iter().find(|e| screen["event"] == e.0) {
                    path.push_str(&format!("&event%5B%5D={}", event.0));
                }
                self.page(&path, screen).await
            }
            "dns" => {
                let data = self.get(&format!("domains/{domain}/dns-records")).await?;
                screen["records"] = data["data"].clone();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = text(screen, "kind");
        if kind == "rename" {
            let actions = vec![view.submit("Rename", "rename", screen["id"].clone())];
            let name = text(screen, "name");
            let field = kit::field("TextField", "name", "Name", json!({"defaultValue": name, "placeholder": name, "required": true}));
            return ("Rename Token".into(), kit::form("Rename Token", vec![field], actions));
        }
        let again = refresh(view);
        if kind == "templates" {
            return draw_templates(screen, view, again);
        }
        let rows = array(&screen["rows"]).iter();
        let children: Vec<Value> = match kind {
            "domains" => rows.map(|row| domain_row(row, view, &again)).collect(),
            "activity" => rows.map(|row| activity_row(row, view, &again)).collect(),
            "webhooks" => rows.map(|row| webhook_row(row, view, &again)).collect(),
            "tokens" => rows.map(|row| token_row(row, view, &again)).collect(),
            "users" => rows.map(|row| user_row(row, view, &again)).collect(),
            _ => RECORDS.iter().filter_map(|r| record_row(r, &screen["records"][r.0], view, &again)).collect(),
        };
        let (title, empty, hint) = match kind {
            "domains" => ("Domains", "No Domains", "Add a domain on the MailerSend website first."),
            "activity" => ("Activity", "No Activity", "Nothing of this kind happened in the last 24 hours."),
            "webhooks" => ("Webhooks", "No Webhooks", "This domain has no webhooks."),
            "tokens" => ("Tokens", "No API Tokens", "Your account has no API tokens."),
            "users" => ("Users", "No Users", "Your team has no other users."),
            _ => ("DNS Records", "No DNS Records", "MailerSend lists no records for this domain."),
        };
        let mut props = json!({"searchBarPlaceholder": "Filter", "pagination": {"hasMore": screen["more"] == true}});
        if kind == "activity" {
            let selected = screen["event"].as_str().unwrap_or("all");
            let options: Vec<(&str, &str)> = [("all", "All events")].into_iter().chain(EVENTS.iter().map(|e| (e.0, e.1))).collect();
            props["searchBarAccessory"] = kit::choice(view, "Event", "event", selected, true, &options);
        }
        let children = if children.is_empty() { vec![ui::empty("List.EmptyView", empty, hint, &[again])] } else { children };
        let name = text(&screen["domain"], "name");
        let title = if name.is_empty() { title.to_owned() } else { format!("{name}: {title}") };
        (title, kit::list(children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "rename" => {
                let name = kit::typed(payload, "name");
                if name.is_empty() || name.chars().count() > 50 {
                    return Err("The name needs 1 to 50 characters".into());
                }
                self.put(&format!("token/{}", part(&data)), json!({"name": name})).await?;
                Ok(After::Done("Token renamed".into()))
            }
            "toggle" => {
                let rows = array(&screen["rows"]);
                let row = rows.iter().find(|r| r["id"] == data).ok_or("That token is no longer in the list")?;
                let next = if row["status"] == "pause" { "unpause" } else { "pause" };
                if next == "pause" {
                    let title = format!("Pause {}?", text(row, "name"));
                    if !confirm(ctx, &title, "Programs that use this token stop working until you resume it.", "Pause").await? {
                        return Ok(After::Redraw);
                    }
                }
                self.put(&format!("token/{}/settings", part(&data)), json!({"status": next})).await?;
                Ok(After::Changed(if next == "pause" { "Token paused" } else { "Token resumed" }.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn website(view: &mut View, path: &str) -> String {
    view.action("Open in MailerSend", "open", format!("{SITE}{path}"))
}

fn domain_row(row: &Value, view: &mut View, again: &str) -> Value {
    let id = kit::id(&row["id"]);
    let domain = json!({"id": row["id"], "name": row["name"]});
    let actions = vec![
        view.action("View Activity", "push", json!({"kind": "activity", "domain": domain})),
        view.action("View Webhooks", "push", json!({"kind": "webhooks", "domain": domain})),
        view.action("View DNS Records", "push", json!({"kind": "dns", "domain": domain})),
        website(view, &format!("domains/{}", sdk::encode_component(&id))),
        again.to_owned(),
    ];
    let count = |name: &str| note(format!("{} {name}", row["domain_stats"][name].as_u64().unwrap_or(0)));
    let verified = row["is_verified"] == true;
    let accessories = vec![count("sent"), count("delivered"), count("rejected"), light(if verified { "Verified" } else { "Not verified" }, verified)];
    kit::row(&id, text(row, "name"), "", accessories, actions)
}

fn activity_row(row: &Value, view: &mut View, again: &str) -> Value {
    let recipient = text(&row["email"]["recipient"], "email");
    let actions = vec![copy(view, "Copy Recipient", recipient, "Address copied"), again.to_owned()];
    let kind = text(row, "type");
    let (title, color) = EVENTS.iter().find(|e| e.0 == kind).map_or((kind, "secondary"), |e| (e.1, e.2));
    let accessories = vec![tag(title, color), note(kit::stamp(text(row, "created_at")))];
    kit::row(&kit::id(&row["id"]), recipient, text(&row["email"], "subject"), accessories, actions)
}

fn webhook_row(row: &Value, view: &mut View, again: &str) -> Value {
    let actions = vec![copy(view, "Copy Webhook URL", text(row, "url"), "URL copied"), again.to_owned()];
    let enabled = row["enabled"] == true;
    let accessories = vec![
        note(plural(array(&row["events"]).len(), "event")),
        tag(if row["editable"] == false { "Read only" } else { "" }, "secondary"),
        note(kit::stamp(text(row, "updated_at"))),
        light(if enabled { "On" } else { "Off" }, enabled),
    ];
    kit::row(&kit::id(&row["id"]), text(row, "name"), text(row, "url"), accessories, actions)
}

fn token_row(row: &Value, view: &mut View, again: &str) -> Value {
    let paused = row["status"] == "pause";
    let toggle = if paused { view.action("Resume Token", "toggle", row["id"].clone()) } else { danger(view, "Pause Token", "toggle", row["id"].clone()) };
    let rename = json!({"kind": "rename", "id": row["id"], "name": row["name"]});
    let actions = vec![view.action("Rename Token", "push", rename), toggle, again.to_owned()];
    let accessories = vec![
        note(row["domain"]["name"].as_str().unwrap_or("All domains")),
        note(kit::stamp(text(row, "created_at"))),
        light(if paused { "Paused" } else { "Active" }, !paused),
    ];
    kit::row(&kit::id(&row["id"]), text(row, "name"), scopes(row), accessories, actions)
}

fn user_row(row: &Value, view: &mut View, again: &str) -> Value {
    let email = text(row, "email");
    let name = format!("{} {}", text(row, "name"), text(row, "last_name"));
    let name = if name.trim().is_empty() { email } else { name.trim() };
    let actions = vec![copy(view, "Copy Email", email, "Email copied"), again.to_owned()];
    let guarded = row["2fa"] == true;
    let accessories = vec![note(text(row, "role")), light(if guarded { "2FA on" } else { "2FA off" }, guarded)];
    kit::row(&kit::id(&row["id"]), name, email, accessories, actions)
}

fn record_row(known: &(&str, &str), record: &Value, view: &mut View, again: &str) -> Option<Value> {
    let value = text(record, "value");
    if value.is_empty() {
        return None;
    }
    let host = text(record, "hostname");
    let actions = vec![copy(view, "Copy Value", value, "Value copied"), copy(view, "Copy Host", host, "Host copied"), again.to_owned()];
    let priority = kit::id(&record["priority"]);
    let priority = if priority.is_empty() { priority } else { format!("priority {priority}") };
    Some(kit::row(known.0, known.1, &format!("{host} → {value}"), vec![note(priority), tag(text(record, "type"), "blue")], actions))
}

fn draw_templates(screen: &Value, view: &mut View, again: String) -> (String, Value) {
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|row| {
            let id = kit::id(&row["id"]);
            let actions = vec![website(view, &format!("templates/{}", sdk::encode_component(&id))), copy(view, "Copy Template ID", &id, "ID copied"), again.clone()];
            let name = ui::clean_line(text(row, "name"), 200);
            let content = web::safe_link(text(row, "image_path")).filter(|link| link.starts_with("https://")).unwrap_or_else(|| name.clone());
            let title = if name.is_empty() { "Untitled" } else { &name };
            ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": id, "content": content, "actionIds": actions}), vec![])
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("Grid.EmptyView", "No Templates", "Templates made on the MailerSend website appear here.", &[again]));
    }
    let props = json!({"columns": 4, "searchBarPlaceholder": "Filter templates", "pagination": {"hasMore": screen["more"] == true}});
    ("Templates".into(), ui::node("Grid", props, children))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = MailerSend { token: kit::key(payload, "token", NO_KEY) };
    if command == "api-quota" {
        return match op {
            "extension:run-command" => app.quota().await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message),
            _ => Ok(sdk::unchanged()),
        };
    }
    kit::serve(&app, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_summed_up() {
        assert_eq!(scopes(&json!({"scopes": ["email_full"]})), "Sending access");
        assert_eq!(scopes(&json!({"scopes": FULL})), "Full access");
        assert_eq!(scopes(&json!({"scopes": ["email_full", "sms_read"]})), "Custom access");
        assert_eq!(scopes(&json!({})), "Custom access");
    }

    #[test]
    fn damaged_rows_still_draw() {
        let app = MailerSend { token: Ok("t".into()) };
        for kind in ["domains", "activity", "webhooks", "tokens", "users", "templates", "dns"] {
            app.draw(&json!({"kind": kind, "rows": [{}, {"id": 5, "email": "x"}, null], "records": {"spf": [], "dkim": null}}), &mut View::default());
        }
    }
}
