//! TempMail: a Mail.tm address that can renew itself, plus the command that resets it.
use crate::{
    files::{confirm, explain, notice, safe_name},
    mail_tm::{self as mail, Fail},
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Mail.tm allows 40 requests a minute from one computer.
const POLL_MS: u64 = 10_000;
const EXPIRY: [(u64, &str); 8] = [
    (0, "Never"),
    (5, "5 minutes"),
    (10, "10 minutes"),
    (30, "30 minutes"),
    (60, "1 hour"),
    (720, "12 hours"),
    (1440, "1 day"),
    (10_080, "1 week"),
];

fn expiry_text(minutes: u64) -> String {
    match EXPIRY.iter().find(|(m, _)| *m == minutes) {
        Some((0, _)) => "Never expires".into(),
        Some((_, name)) => format!("Expires after {name} unused"),
        None => format!("Expires after {minutes} minutes unused"),
    }
}

/// Whether the address was left alone for longer than the user allowed.
fn expired(store: &Value, now: DateTime<Utc>) -> bool {
    let minutes = store["expiryMinutes"].as_u64().unwrap_or(0);
    let last = DateTime::parse_from_rfc3339(ui::text(store, "lastActive"));
    match last {
        Ok(last) if minutes > 0 => (now - last.with_timezone(&Utc)).num_seconds() > (minutes * 60) as i64,
        _ => false,
    }
}

fn user_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim().to_lowercase();
    if name.is_empty() {
        return Err("Enter a user name");
    }
    if name.contains(char::is_whitespace) {
        return Err("A user name cannot contain spaces");
    }
    if name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        return Err("Use up to 64 Latin letters, digits, dots, dashes or underscores");
    }
    Ok(name)
}

fn screen(view: ui::View, state: &mut Value, name: &str, root: Value) -> Value {
    let mut reply = view.finish(state, "TempMail", root);
    state["screen"] = json!(name);
    reply["refreshMs"] = Value::Null;
    reply
}

fn problem(state: &mut Value, title: &str, fail: Fail) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![];
    if fail == Fail::Gone {
        actions.push(view.action("Create New Address", "create", Value::Null));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    actions.push(view.action("Open Mail.tm", "site", Value::Null));
    let markdown = format!("# {title}\n\n{}", ui::escape_markdown(&fail.text()));
    screen(view, state, "problem", ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

async fn create_random(ctx: &ExtensionContext) -> Result<String, String> {
    let domains = mail::domains().await?;
    let address = format!("{}@{}", mail::readable_name()?, domains.first().ok_or("No address available")?);
    let address = mail::create(ctx, address).await?.ok_or("Mail.tm refused the new address. Try again.")?;
    touch(ctx).await?;
    Ok(address)
}

async fn touch(ctx: &ExtensionContext) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    mail::change(ctx, move |value| value["lastActive"] = json!(now)).await.map(|_| ())
}

async fn open(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let store = match mail::store(ctx).await {
        Ok(store) => store,
        Err(reason) => return problem(state, "Could not open the mailbox", Fail::Other(reason)),
    };
    let had_one = store["account"].is_object();
    if had_one && !expired(&store, Utc::now()) {
        return inbox(ctx, state).await;
    }
    match create_random(ctx).await {
        Ok(address) if had_one => notice(inbox(ctx, state).await, &format!("The old address expired. The new one is {address}"), true),
        Ok(_) => inbox(ctx, state).await,
        Err(reason) => problem(state, "Could not create a mailbox", Fail::Other(reason)),
    }
}

async fn inbox(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let loaded = async {
        let messages = mail::messages(ctx).await?;
        touch(ctx).await?;
        Ok((messages, mail::store(ctx).await?))
    };
    match loaded.await {
        Ok((messages, store)) => {
            state["mark"] = json!(mark(&messages, &store));
            render(&messages, &store, state)
        }
        Err(fail) => problem(state, "Could not load the mailbox", fail),
    }
}

/// What the inbox shows, to leave the screen alone while nothing changed.
fn mark(messages: &[Value], store: &Value) -> String {
    let rows: Vec<Value> = messages.iter().map(|m| json!([m["id"], m["seen"]])).collect();
    json!([store["account"]["address"], store["expiryMinutes"], rows]).to_string()
}

/// The background check for new mail. A short outage keeps the list; the next check repairs it.
async fn poll(ctx: &ExtensionContext, state: &mut Value) -> Value {
    if state["screen"] != "inbox" {
        return sdk::unchanged();
    }
    match mail::messages(ctx).await {
        Ok(messages) => {
            let _ = touch(ctx).await;
            let Ok(store) = mail::store(ctx).await else {
                return sdk::unchanged();
            };
            let mark = mark(&messages, &store);
            if state["mark"] == mark.as_str() {
                return sdk::unchanged();
            }
            state["mark"] = json!(mark);
            render(&messages, &store, state)
        }
        Err(Fail::Gone) => problem(state, "Could not load the mailbox", Fail::Gone),
        Err(Fail::Other(_)) => sdk::unchanged(),
    }
}

fn render(messages: &[Value], store: &Value, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut address = vec![view.action("Copy Email Address", "copy-address", Value::Null)];
    address.extend(EXPIRY.iter().map(|(minutes, name)| view.action(&format!("Set Expiry: {name}"), "expiry", *minutes)));
    address.push(refresh.clone());
    let fresh = vec![
        view.action("New Random Address", "random", Value::Null),
        view.action("New Custom Address", "custom", Value::Null),
    ];
    let site = vec![view.action("Open Mail.tm", "site", Value::Null)];
    let mut rows: Vec<Value> = messages
        .iter()
        .map(|message| {
            let id = ui::text(message, "id");
            let actions = vec![
                view.action("View Email", "view", id),
                view.action("Open in Mail App", "mail-app", id),
                view.action("Open Text in Browser", "browser", id),
                view.action("Download Email", "save", id),
                view.action("Delete Email", "delete", id),
                refresh.clone(),
            ];
            let mut row = ui::list_item(
                id,
                &mail::subject(message),
                &format!("{}  {}", mail::person(&message["from"]), ui::clean_line(ui::text(message, "intro"), 160)),
                None,
                actions,
            );
            let received = mail::when(ui::text(message, "createdAt"));
            row["props"]["accessories"] =
                json!([{"text": if message["seen"] == true { received } else { format!("Unread, {received}") }}]);
            row
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::list_item("empty", "No messages yet", "New mail appears here by itself", None, vec![refresh]));
    }
    let expiry = expiry_text(store["expiryMinutes"].as_u64().unwrap_or(0));
    let current = vec![
        ui::list_item("address", ui::text(&store["account"], "address"), "Current address", Some(&expiry), address),
        ui::list_item("new", "Get a new address", "The current mailbox is deleted", None, fresh),
    ];
    let about = vec![ui::list_item("about", "Mail.tm", "The service behind these addresses", None, site)];
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search mail"}),
        vec![ui::section("Address", current), ui::section("Messages", rows), ui::section("About", about)],
    );
    let mut reply = screen(view, state, "inbox", root);
    reply["refreshMs"] = json!(POLL_MS);
    reply
}

async fn message(ctx: &ExtensionContext, state: &mut Value, id: &str) -> CoreResult {
    let message = mail::message(ctx, id).await.map_err(Fail::text)?;
    if message["seen"] != true {
        mail::mark_read(ctx, id).await;
    }
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let mut actions = vec![
        view.action("Open in Mail App", "mail-app", id),
        view.action("Open Text in Browser", "browser", id),
        view.action("Copy Text", "copy-text", id),
    ];
    let sender = ui::clean_line(ui::text(&message["from"], "address"), 300);
    if !sender.is_empty() {
        actions.push(view.action("Copy Sender Address", "copy", sender));
    }
    for file in mail::list(&message["attachments"]).iter().take(20) {
        let name = safe_name(ui::text(file, "filename"), "attachment");
        let data = json!([id, ui::text(file, "id"), name]);
        actions.push(view.action(&format!("Download {name}"), "attachment", data));
    }
    actions.push(view.action("Download Email", "save", id));
    actions.push(view.action("Delete Email", "delete", id));
    Ok(screen(view, state, "message", mail::detail(&message, back, actions)))
}

async fn form(state: &mut Value) -> CoreResult {
    let domains = mail::domains().await?;
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let create = view.submit("Create Address", "create-custom", json!(domains));
    let options = domains
        .iter()
        .map(|d| ui::node("Form.Dropdown.Item", json!({"value": d, "title": d}), vec![]))
        .collect();
    let root = ui::node(
        "Form",
        json!({"navigationTitle": "New Address", "actionIds": [create], "backActionId": back}),
        vec![
            ui::node("Form.TextField", json!({"id": "username", "title": "User name", "placeholder": "jane.doe", "required": true}), vec![]),
            ui::node("Form.Dropdown", json!({"id": "domain", "title": "Domain", "defaultValue": domains.first()}), options),
            ui::node("Form.Checkbox", json!({"id": "expiresNever", "title": "Expiry", "label": "Never expires", "defaultValue": true}), vec![]),
            ui::node("Form.Description", json!({"title": "", "text": "The current mailbox and its messages are deleted once the new address exists."}), vec![]),
        ],
    );
    Ok(screen(view, state, "form", root))
}

async fn create_custom(ctx: &ExtensionContext, state: &mut Value, domains: &Value, form: &Value) -> CoreResult {
    let name = user_name(ui::text(form, "username"))?;
    let domain = ui::text(form, "domain");
    if !mail::list(domains).iter().any(|d| d == domain) {
        return Err("Choose a domain from the list".into());
    }
    let address = format!("{name}@{domain}");
    if !confirm_new(ctx, &format!("Switch to {address}?")).await? {
        return Ok(sdk::unchanged());
    }
    let address = mail::create(ctx, address).await?.ok_or("That address is taken or not allowed. Choose another user name.")?;
    let never = form["expiresNever"].as_bool().unwrap_or(true);
    let now = Utc::now().to_rfc3339();
    mail::change(ctx, move |value| {
        value["lastActive"] = json!(now);
        if never {
            value["expiryMinutes"] = json!(0);
        }
    })
    .await?;
    Ok(notice(inbox(ctx, state).await, &format!("Your address is now {address}"), true))
}

async fn confirm_new(ctx: &ExtensionContext, title: &str) -> Result<bool, String> {
    confirm(ctx, title, "The current mailbox and all its messages are deleted.", "Create").await
}

async fn act(ctx: &ExtensionContext, state: &mut Value, verb: &str, data: &Value, form_values: &Value) -> CoreResult {
    let id = data.as_str().unwrap_or_default();
    match verb {
        "copy-address" => {
            let store = mail::store(ctx).await?;
            let address = Some(ui::text(&store["account"], "address")).filter(|a| !a.is_empty()).ok_or("There is no address yet")?;
            ui::copy_text(ctx, address, "Email address copied").await
        }
        "copy" => ui::copy_text(ctx, id, "Copied").await,
        "copy-text" => {
            let message = mail::message(ctx, id).await.map_err(Fail::text)?;
            ui::copy_text(ctx, &mail::body(&message).plain, "Message copied").await
        }
        "site" => ui::open_url(ctx, mail::SITE).await,
        "expiry" => {
            let minutes = data.as_u64().unwrap_or(0);
            mail::change(ctx, move |value| value["expiryMinutes"] = json!(minutes)).await?;
            Ok(notice(inbox(ctx, state).await, &expiry_text(minutes), true))
        }
        "random" => {
            if !confirm_new(ctx, "Get a new address?").await? {
                return Ok(sdk::unchanged());
            }
            let address = create_random(ctx).await?;
            Ok(notice(inbox(ctx, state).await, &format!("Your address is now {address}"), true))
        }
        // Offered only when Mail.tm no longer knows the current mailbox.
        "create" => match create_random(ctx).await {
            Ok(_) => Ok(inbox(ctx, state).await),
            Err(reason) => Ok(problem(state, "Could not create a mailbox", Fail::Other(reason))),
        },
        "custom" => form(state).await,
        "" => Ok(sdk::unchanged()),
        "create-custom" => create_custom(ctx, state, data, form_values).await,
        "view" => message(ctx, state, id).await,
        "browser" => mail::open_in_browser(ctx, id).await.map(|_| sdk::unchanged()),
        "mail-app" => mail::open_in_mail_app(ctx, id).await.map(|_| sdk::unchanged()),
        "save" => Ok(notice(sdk::unchanged(), &mail::save_eml(ctx, id).await?, true)),
        "attachment" => {
            let part = |index: usize| data[index].as_str().unwrap_or_default();
            let saved = mail::save_attachment(ctx, part(0), part(1), part(2)).await?;
            Ok(notice(sdk::unchanged(), &saved, true))
        }
        "delete" => {
            if !confirm(ctx, "Delete this email?", "It is removed from Mail.tm and cannot be restored.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            mail::delete_message(ctx, id).await.map_err(Fail::text)?;
            Ok(notice(inbox(ctx, state).await, "Email deleted", true))
        }
        _ => Ok(open(ctx, state).await),
    }
}

fn reset_screen(state: &mut Value, done: bool) -> Value {
    let mut view = ui::View::default();
    let empty = if done {
        ui::empty("List.EmptyView", "TempMail was reset", "Open Mailbox creates a new address.", &[])
    } else {
        let reset = view.action("Reset", "reset", Value::Null);
        let text = "This helps when the mailbox keeps failing. The address, its messages and the expiry setting are removed.";
        ui::empty("List.EmptyView", "Reset TempMail?", text, &[reset])
    };
    screen(view, state, "reset", ui::node("List", json!({}), vec![empty]))
}

async fn reset(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let detail = "The current address and all its messages are lost. The expiry setting goes back to never.";
    if !confirm(ctx, "Reset TempMail?", detail, "Reset").await? {
        return Ok(sdk::unchanged());
    }
    // Reset must work even when the service or the saved data is broken.
    let _ = mail::delete_account(ctx).await;
    if mail::forget(ctx, true).await.is_err() {
        let _ = tokio::fs::remove_file(ctx.paths.data_dir.join("mailbox").join("storage.json")).await;
        mail::forget(ctx, true).await?;
    }
    Ok(reset_screen(state, true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let result = match (op, command) {
        ("extension:run-command", "reset") => Ok(reset_screen(state, false)),
        ("extension:run-command", _) => Ok(open(ctx, state).await),
        ("extension:refresh-session", _) => Ok(poll(ctx, state).await),
        ("extension:invoke-action", _) => match (command, ui::route(state, payload)) {
            ("reset", Some(_)) => reset(ctx, state).await,
            ("reset", None) => Ok(reset_screen(state, false)),
            (_, route) => {
                let (verb, data) = route.unwrap_or_default();
                act(ctx, state, &verb, &data, &payload["formValues"]).await
            }
        },
        _ => Ok(sdk::unchanged()),
    };
    explain(op, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_expires_only_after_the_chosen_time() {
        let now = DateTime::parse_from_rfc3339("2026-01-02T10:00:00Z").unwrap().with_timezone(&Utc);
        let store = |minutes: u64, last: &str| json!({"expiryMinutes": minutes, "lastActive": last});
        assert!(expired(&store(5, "2026-01-02T09:54:59Z"), now));
        assert!(!expired(&store(5, "2026-01-02T09:55:00Z"), now));
        assert!(!expired(&store(0, "2020-01-01T00:00:00Z"), now));
        assert!(!expired(&store(5, "broken"), now));
        assert!(!expired(&json!({}), now));
    }

    #[test]
    fn user_names_are_checked_before_anything_is_sent() {
        assert_eq!(user_name(" Jane.Doe "), Ok("jane.doe".into()));
        for bad in ["", "  ", "a b", "имя", "a@b", "🙂", &"a".repeat(65)] {
            assert!(user_name(bad).is_err(), "{bad}");
        }
    }
}
