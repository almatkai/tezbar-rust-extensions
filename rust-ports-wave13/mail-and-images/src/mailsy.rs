//! Mailsy: one disposable Mail.tm address and its inbox.
use crate::{
    files::{confirm, explain, notice},
    mail_tm::{self as mail, Fail},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

fn screen(view: ui::View, state: &mut Value, root: Value) -> Value {
    let mut reply = view.finish(state, "Mailsy", root);
    reply["refreshMs"] = Value::Null;
    reply
}

fn problem(state: &mut Value, title: &str, reason: &str, gone: bool) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![];
    if gone {
        actions.push(view.action("Create New Address", "create", Value::Null));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    actions.push(view.action("Open Mail.tm", "site", Value::Null));
    let markdown = format!("# {title}\n\n{}", ui::escape_markdown(reason));
    screen(view, state, ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

fn signed_out(state: &mut Value, title: &str) -> Value {
    let mut view = ui::View::default();
    let create = view.action("Create New Address", "create", Value::Null);
    let empty = ui::empty("List.EmptyView", title, "Create a new address when you need one.", &[create]);
    screen(view, state, ui::node("List", json!({}), vec![empty]))
}

async fn create(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let made = async {
        let domains = mail::domains().await?;
        let address = format!("{}@{}", mail::random_word::<12>()?, domains.first().ok_or("No address available")?);
        mail::create(ctx, address).await?.ok_or_else(|| "Mail.tm refused the new address. Try again.".to_owned())
    };
    match made.await {
        Ok(_) => inbox(ctx, state).await,
        Err(reason) => problem(state, "Could not create a mailbox", &reason, false),
    }
}

async fn open(ctx: &ExtensionContext, state: &mut Value) -> Value {
    match mail::store(ctx).await {
        Ok(store) if store["account"].is_object() => inbox(ctx, state).await,
        Ok(_) => create(ctx, state).await,
        Err(reason) => problem(state, "Could not open the mailbox", &reason, false),
    }
}

async fn inbox(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let messages = match mail::messages(ctx).await {
        Ok(messages) => messages,
        Err(fail) => {
            let gone = fail == Fail::Gone;
            return problem(state, "Could not load the mailbox", &fail.text(), gone);
        }
    };
    let address = mail::store(ctx).await.map(|s| ui::text(&s["account"], "address").to_owned()).unwrap_or_default();
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let account = vec![
        view.action("Copy Email", "copy-address", Value::Null),
        view.action("Copy Password", "copy-password", Value::Null),
        refresh.clone(),
        view.action("Open Mail.tm", "site", Value::Null),
        view.action("Log Out", "logout", Value::Null),
        view.action("Delete Account", "delete-account", Value::Null),
    ];
    let rows = messages
        .iter()
        .map(|message| {
            let id = ui::text(message, "id");
            let actions = vec![
                view.action("View Message", "view", id),
                view.action("Open Text in Browser", "browser", id),
                view.action("Delete Message", "delete", id),
                refresh.clone(),
            ];
            let mut row = ui::list_item(
                id,
                &mail::subject(message),
                &mail::person(&message["from"]),
                Some(&mail::when(ui::text(message, "createdAt"))),
                actions,
            );
            row["props"]["keywords"] = json!([ui::clean_line(ui::text(message, "intro"), 200)]);
            row
        })
        .collect::<Vec<_>>();
    let rows = if rows.is_empty() {
        vec![ui::list_item("empty", "No messages yet", "Refresh after something was sent to this address", None, vec![refresh])]
    } else {
        rows
    };
    let account = ui::list_item("account", &address, "Current address", Some("Mail.tm"), account);
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search mail"}),
        vec![ui::section("Account", vec![account]), ui::section("Messages", rows)],
    );
    screen(view, state, root)
}

async fn view(ctx: &ExtensionContext, state: &mut Value, id: &str) -> CoreResult {
    let message = mail::message(ctx, id).await.map_err(Fail::text)?;
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let actions = vec![
        view.action("Open Text in Browser", "browser", id),
        view.action("Copy Text", "copy-text", id),
        view.action("Delete Message", "delete", id),
    ];
    Ok(screen(view, state, mail::detail(&message, back, actions)))
}

async fn act(ctx: &ExtensionContext, state: &mut Value, verb: &str, data: &str) -> CoreResult {
    match verb {
        "copy-address" | "copy-password" => {
            let (key, done) = if verb == "copy-address" { ("address", "Email copied") } else { ("password", "Password copied") };
            let store = mail::store(ctx).await?;
            let text = Some(ui::text(&store["account"], key)).filter(|t| !t.is_empty()).ok_or("There is no mailbox yet")?;
            ui::copy_text(ctx, text, done).await
        }
        "copy-text" => {
            let message = mail::message(ctx, data).await.map_err(Fail::text)?;
            ui::copy_text(ctx, &mail::body(&message).plain, "Message copied").await
        }
        "site" => ui::open_url(ctx, mail::SITE).await,
        "view" => view(ctx, state, data).await,
        "browser" => {
            mail::open_in_browser(ctx, data).await?;
            Ok(sdk::unchanged())
        }
        "delete" => {
            if !confirm(ctx, "Delete this message?", "It is removed from Mail.tm and cannot be restored.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            mail::delete_message(ctx, data).await.map_err(Fail::text)?;
            Ok(notice(inbox(ctx, state).await, "Message deleted", true))
        }
        "delete-account" => {
            let detail = "The address and all its messages are removed from Mail.tm and cannot be restored.";
            if !confirm(ctx, "Delete this mailbox?", detail, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            mail::delete_account(ctx).await?;
            Ok(signed_out(state, "Mailbox deleted"))
        }
        "logout" => {
            let detail = "Tezbar forgets the address and its password. Copy both first if you want to open the mailbox on mail.tm later.";
            if !confirm(ctx, "Log out of this mailbox?", detail, "Log Out").await? {
                return Ok(sdk::unchanged());
            }
            mail::forget(ctx, false).await?;
            Ok(signed_out(state, "Logged out"))
        }
        "create" => Ok(create(ctx, state).await),
        "" => Ok(sdk::unchanged()),
        _ => Ok(open(ctx, state).await),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let result = match op {
        "extension:run-command" => Ok(open(ctx, state).await),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            act(ctx, state, &verb, data.as_str().unwrap_or_default()).await
        }
        _ => Ok(sdk::unchanged()),
    };
    explain(op, result)
}
