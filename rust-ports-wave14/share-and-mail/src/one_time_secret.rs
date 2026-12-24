//! One-Time Secret: links that show a secret once. The secret, the passphrase and the token are
//! only sent to the service; none of them is stored or shown again.
use crate::kit;
use base64::Engine;
use kit::{array, confirm, copy, danger, note, refresh, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const CHOICES: &str = "choices";
const HOUR: u64 = 3600;
const TIMES: [(&str, &str); 11] = [
    ("60", "1 minute"), ("300", "5 minutes"), ("1800", "30 minutes"), ("3600", "1 hour"), ("14400", "4 hours"),
    ("43200", "12 hours"), ("86400", "1 day"), ("259200", "3 days"), ("604800", "7 days"), ("1209600", "14 days"),
    ("2592000", "30 days"),
];

struct Service {
    site: String,
    /// The account, as sent in the Authorization header.
    login: Option<String>,
}

fn service(payload: &Value) -> Service {
    let preferences = &payload["preferences"];
    let region = text(preferences, "region");
    let region = if ["ca", "eu", "nz", "uk", "us"].contains(&region) { region } else { "uk" };
    let (user, token) = (text(preferences, "username").trim(), text(preferences, "apiToken").trim());
    let login = (!user.is_empty() && !token.is_empty())
        .then(|| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"))));
    Service { site: format!("https://{region}.onetimesecret.com"), login }
}

fn number(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_f64().map(|n| n as i64)).or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

fn yes(value: &Value) -> bool {
    *value == true || *value == 1 || value == "true" || value == "1"
}

fn first<'a>(record: &'a Value, names: &[&str]) -> &'a str {
    names.iter().map(|name| text(record, name)).find(|s| !s.is_empty()).unwrap_or_default()
}

/// One receipt in the shape this extension keeps. The service has renamed several fields.
fn receipt(item: &Value) -> Option<Value> {
    let r = if item["receipt"].is_object() { &item["receipt"] } else { item };
    let key = first(r, &["key", "identifier", "metadata_key"]);
    let state = text(r, "state");
    let status = if yes(&r["is_burned"]) || state == "burned" {
        "Burned"
    } else if yes(&r["is_received"]) || yes(&r["is_revealed"]) || matches!(state, "revealed" | "received") {
        "Revealed"
    } else if yes(&r["is_viewed"]) || yes(&r["is_previewed"]) || matches!(state, "previewed" | "viewed") {
        "Viewed"
    } else if state == "expired" {
        "Expired"
    } else {
        "New"
    };
    let left = [&r["metadata_ttl"], &r["receipt_ttl"]].into_iter().map(number).find(|n| *n > 0).unwrap_or(0);
    (!key.is_empty()).then(|| {
        json!({
            "key": key, "secret": first(r, &["secret_identifier"]), "short": first(r, &["secret_shortid", "shortid"]),
            "left": left, "locked": yes(&r["has_passphrase"]), "created": number(&r["created"]), "status": status,
        })
    })
}

fn receipts(data: &Value) -> Vec<Value> {
    let record = &data["record"];
    let mut found: Vec<Value> = vec![];
    for part in [data, record, &record["details"], &data["details"]] {
        for name in ["records", "notreceived", "received"] {
            for row in array(&part[name]).iter().filter_map(receipt) {
                if !found.iter().any(|known| known["key"] == row["key"]) {
                    found.push(row);
                }
            }
        }
    }
    found
}

fn left(seconds: i64) -> String {
    match (seconds / 3600, seconds % 3600 / 60) {
        _ if seconds <= 0 => "expired".into(),
        (hours, _) if hours > 48 => format!("{}d left", (seconds + 43_200) / 86_400),
        (0, minutes) => format!("{minutes}m left"),
        (hours, minutes) => format!("{hours}h {minutes}m left"),
    }
}

impl Service {
    fn request(&self, method: Method, path: &str) -> web::Request {
        let request = web::Request::new(method, format!("{}/api/v2{path}", self.site)).header("Accept", "application/json");
        match &self.login {
            Some(login) => request.header("Authorization", login.clone()),
            None => request,
        }
    }

    /// Stores the secret and returns the link that shows it.
    async fn conceal(&self, secret: &str, seconds: u64, passphrase: &str) -> Result<String, Fault> {
        let mut inner = json!({"secret": secret, "ttl": seconds});
        if !passphrase.is_empty() {
            inner["passphrase"] = json!(passphrase);
        }
        let request = self.request(Method::POST, "/secret/conceal").body(web::Body::Json(json!({"secret": inner})));
        // Neither the secret nor the passphrase may come back in an error message.
        let data = kit::write(request, secret).await.map_err(|fault| match passphrase {
            "" => fault,
            _ => Fault { message: fault.message.replace(passphrase, "***"), ..fault },
        })?;
        let record = &data["record"];
        let id = [first(&record["receipt"], &["secret_identifier"]), first(&record["secret"], &["key", "identifier"])];
        let id = id.into_iter().find(|id| !id.is_empty());
        match id {
            Some(id) if data["success"] == true => Ok(self.share_link(id)),
            _ => Err("The service did not return a link".into()),
        }
    }

    fn share_link(&self, id: &str) -> String {
        format!("{}/secret/{}", self.site, sdk::encode_component(id))
    }

    /// The link of a listed secret. Some answers leave its id out, so it is looked up then.
    async fn find_link(&self, row: &Value) -> Result<String, Fault> {
        let known = text(row, "secret");
        if !known.is_empty() {
            return Ok(self.share_link(known));
        }
        let path = format!("/private/{}", sdk::encode_component(text(row, "key")));
        let data = kit::read(self.request(Method::GET, &path), "").await?;
        let found = receipt(&data["record"]).or_else(|| receipt(&data)).unwrap_or_default();
        match text(&found, "secret") {
            "" => Err("The service no longer has a link for this secret".into()),
            id => Ok(self.share_link(id)),
        }
    }
}

async fn share(ctx: &ExtensionContext, service: &Service, payload: &Value) -> Result<After, Fault> {
    let secret = text(&payload["formValues"], "secret");
    let passphrase = kit::typed(payload, "passphrase");
    let lifetime = kit::typed(payload, "lifetime").to_owned();
    if secret.trim().is_empty() {
        return Err("Enter the secret first".into());
    }
    if !passphrase.is_empty() && passphrase.chars().count() < 8 {
        return Err("The passphrase needs at least 8 characters".into());
    }
    let Some((_, label)) = TIMES.iter().find(|t| t.0 == lifetime) else { return Err("Choose how long the link works".into()) };
    let detail = format!("It is sent to {} and can be opened once within {label} by anyone with the link.", service.site);
    if !confirm(ctx, "Send this secret?", &detail, "Send").await? {
        return Ok(After::Redraw);
    }
    let link = service.conceal(secret, lifetime.parse().unwrap_or(HOUR), passphrase).await?;
    // The last lifetime is offered again next time. Losing it is harmless.
    let _ = sdk::update_store(ctx, CHOICES, move |store| {
        store["lifetime"] = json!(lifetime);
        Ok(())
    })
    .await;
    let said = match ui::copy_text(ctx, &link, "").await {
        Ok(_) => "The link is on your clipboard",
        Err(_) => "The secret is stored, but its link could not be copied. Use Copy Link.",
    };
    Ok(After::Swap(json!({"kind": "done", "link": link, "label": label}), said.into()))
}

impl App for Service {
    fn home(&self, command: &str) -> Value {
        json!({"kind": if command == "recent-secrets" { "recent" } else { "form" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "form" => screen["lifetime"] = sdk::read_store(ctx, CHOICES).await.unwrap_or_default()["lifetime"].take(),
            "recent" => {
                if self.login.is_none() {
                    return Err(Fault::setup("Recent secrets belong to an account. Add your username and API token in the extension settings."));
                }
                let data = kit::read(self.request(Method::GET, "/private/recent"), "").await?;
                if !data.is_object() {
                    return Err("The service answered in a format this extension does not know".into());
                }
                screen["rows"] = json!(receipts(&data));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "recent" => self.draw_recent(screen, view),
            "done" => {
                let actions = vec![
                    copy(view, "Copy Link", text(screen, "link"), "Link copied"),
                    view.action("Send Another Secret", "again", Value::Null),
                ];
                let label = text(screen, "label");
                let markdown = format!("# Secret stored\n\nThe link works once, within {label}. Opening it yourself uses it up.");
                ("Secret Stored".into(), kit::page(&markdown, actions))
            }
            _ => {
                let actions = vec![view.submit("Send Secret", "share", Value::Null)];
                let chosen = Some(text(screen, "lifetime")).filter(|l| TIMES.iter().any(|t| t.0 == *l)).unwrap_or("3600");
                let options: Vec<Value> = TIMES.iter().map(|t| json!([t.0, t.1])).collect();
                let fields = vec![
                    kit::field("TextArea", "secret", "Secret", json!({"placeholder": "What only the recipient should read", "required": true})),
                    kit::field("PasswordField", "passphrase", "Passphrase", json!({"placeholder": "Optional, at least 8 characters"})),
                    kit::field("Dropdown", "lifetime", "Lifetime", json!({"defaultValue": chosen, "options": options})),
                ];
                ("Send One-Time Secret".into(), kit::form("Send One-Time Secret", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "share" => share(ctx, self, payload).await,
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            "copy-link" => {
                let link = self.find_link(&data).await?;
                Ok(After::Reply(ui::copy_text(ctx, &link, "Link copied").await?))
            }
            "open-link" => {
                let link = self.find_link(&data).await?;
                Ok(After::Reply(ui::open_url(ctx, &link).await?))
            }
            "burn" => {
                if !confirm(ctx, "Burn this secret?", "Its link stops working. This cannot be undone.", "Burn").await? {
                    return Ok(After::Redraw);
                }
                let path = format!("/private/{}/burn", sdk::encode_component(text(&data, "key")));
                kit::write(self.request(Method::POST, &path).body(web::Body::Json(json!({"continue": "true"}))), "").await?;
                Ok(After::Changed("Secret burned".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Service {
    fn draw_recent(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let settings = view.action("Open Settings", "settings", Value::Null);
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .take(500)
            .map(|row| {
                let key = text(row, "key");
                let mut actions = vec![
                    view.action("Copy Share Link", "copy-link", row.clone()),
                    view.action("Open in Browser", "open-link", row.clone()),
                    view.action("View Receipt", "open", format!("{}/receipt/{}", self.site, sdk::encode_component(key))),
                ];
                if row["status"] == "New" {
                    actions.push(danger(view, "Burn Secret", "burn", row.clone()));
                }
                actions.extend([again.clone(), settings.clone()]);
                let short: String = key.chars().take(12).collect();
                let title = if text(row, "short").is_empty() { &short } else { text(row, "short") };
                let created = row["created"].as_i64().filter(|t| *t > 0).map(|t| kit::millis(t.saturating_mul(1000)));
                let accessories = vec![
                    note(if row["locked"] == true { "Passphrase" } else { "" }),
                    note(left(row["left"].as_i64().unwrap_or(0))),
                    note(created.unwrap_or_default()),
                ];
                kit::row(key, title, text(row, "status"), accessories, actions)
            })
            .collect();
        if children.is_empty() {
            let body = "Secrets you send while signed in appear here.";
            children.push(ui::empty("List.EmptyView", "No Recent Secrets", body, &[again, settings]));
        }
        ("Recent Secrets".into(), kit::list(children, json!({"searchBarPlaceholder": "Search recent secrets"})))
    }
}

/// Send from Clipboard: no view, no passphrase, the lifetime from the settings.
async fn quick(ctx: &ExtensionContext, service: &Service, payload: &Value) -> CoreResult {
    let secret = kit::read_text(ctx, false).await?;
    let secret = secret.trim();
    if secret.is_empty() {
        return Err("The clipboard has no text to send".into());
    }
    let wanted = text(&payload["preferences"], "lifetime");
    let (seconds, label) = TIMES.iter().find(|t| t.0 == wanted).unwrap_or(&TIMES[3]);
    let size = kit::plural(secret.chars().count(), "character");
    let detail = format!("{size} from your clipboard will be sent to {}. Anyone with the link can open it once within {label}.", service.site);
    if !confirm(ctx, "Send the clipboard as a secret?", &detail, "Send").await? {
        return Ok(sdk::no_view("Nothing was sent"));
    }
    let link = service.conceal(secret, seconds.parse().unwrap_or(HOUR), "").await.map_err(|fault| fault.message)?;
    let copied = ui::copy_text(ctx, &link, "").await;
    copied.map_err(|_| "The secret is stored, but its link could not be copied. Send it again.")?;
    Ok(sdk::no_view("The link is on your clipboard"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let service = service(payload);
    match (op, command) {
        ("extension:run-command", "send-from-clipboard") => quick(ctx, &service, payload).await,
        _ => kit::serve(&service, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_are_read_in_old_and_new_shapes() {
        let data = json!({
            "records": [{"key": "a", "secret_identifier": "s", "is_burned": "true", "metadata_ttl": "60"}, {"no": "key"}],
            "record": {"received": [{"identifier": "b", "is_revealed": 1, "receipt_ttl": 7200}, {"key": "a"}]},
            "details": {"notreceived": [{"receipt": {"key": "c", "state": "new", "has_passphrase": true}}, {"key": "d", "state": "previewed"}]},
        });
        let found = receipts(&data);
        let brief: Vec<_> = found.iter().map(|r| (text(r, "key"), text(r, "status"), r["left"].as_i64())).collect();
        assert_eq!(brief, [("a", "Burned", Some(60)), ("b", "Revealed", Some(7200)), ("c", "New", Some(0)), ("d", "Viewed", Some(0))]);
        assert_eq!(found[2]["locked"], true);
        assert!(receipts(&json!({"records": {}})).is_empty());
    }

    #[test]
    fn time_left_is_readable() {
        assert_eq!([left(-1), left(0), left(59), left(3700), left(49 * 3600 + 1)], ["expired", "expired", "0m left", "1h 1m left", "2d left"]);
    }

    #[test]
    fn half_an_account_is_no_account() {
        let with = |user: &str, token: &str| service(&json!({"preferences": {"region": "eu", "username": user, "apiToken": token}}));
        assert_eq!(with("me", "t").login.as_deref(), Some("Basic bWU6dA=="));
        assert_eq!(with("me", "t").site, "https://eu.onetimesecret.com");
        assert!(with("me", " ").login.is_none() && with("", "t").login.is_none());
        assert_eq!(service(&json!({"preferences": {"region": "evil.example/"}})).site, "https://uk.onetimesecret.com");
    }
}
