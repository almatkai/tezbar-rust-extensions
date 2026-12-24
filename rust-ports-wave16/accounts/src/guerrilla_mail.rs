//! Throwaway mail addresses from Guerrilla Mail, and the mail that arrives there.
use crate::{
    html,
    kit::{self, text, After, App, Fault, Page, Row, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.guerrillamail.com/ajax.php";
const STORE: &str = "addresses";
const SERVICE: &str = "Guerrilla Mail";

async fn call(query: &[(&str, &str)], session: &str) -> Result<Value, Fault> {
    let url = kit::address(API, query);
    let safe = session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b',');
    let request = || {
        let request = Request::get(url.as_str());
        if session.is_empty() || !safe { request } else { request.header("Cookie", format!("PHPSESSID={session}")) }
    };
    let answer = kit::judge(kit::read(request).await?, SERVICE)?;
    if answer.is_object() {
        return Ok(answer);
    }
    Err(Fault::titled("Unreadable Answer", "Guerrilla Mail sent an answer without data. Refresh to try again."))
}

/// The part before the @ of what the user typed.
fn local_part(raw: &str) -> Result<String, String> {
    let name = raw.trim().split('@').next().unwrap_or_default().to_lowercase();
    let known = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+');
    if name.is_empty() {
        Err("Enter a user name for the address".into())
    } else if name.len() > 64 || !name.bytes().all(known) {
        Err("Use at most 64 letters a-z, digits, dots, hyphens and underscores for the user name".into())
    } else {
        Ok(name)
    }
}

fn address_in(answer: &Value) -> Result<String, Fault> {
    let address = ui::clean_line(text(answer, "email_addr"), 320);
    if address.split_once('@').is_some_and(|(name, host)| !name.is_empty() && host.contains('.')) {
        return Ok(address);
    }
    Err(Fault::titled("No Address", "Guerrilla Mail sent no address. Try again."))
}

async fn random() -> Result<String, Fault> {
    address_in(&call(&[("f", "get_email_address")], "").await?)
}

/// Opens the mailbox of an address and returns the address and its session.
async fn enter(address: &str) -> Result<(String, String), Fault> {
    let name = local_part(address)?;
    let answer = call(&[("f", "set_email_user"), ("email_user", &name)], "").await?;
    Ok((address_in(&answer)?, text(&answer, "sid_token").to_owned()))
}

fn put_first(list: &mut Value, address: &str) {
    let mut kept: Vec<Value> = kit::array(list).iter().filter(|known| *known != address).cloned().collect();
    kept.insert(0, json!(address));
    kept.truncate(kit::ROWS);
    *list = json!(kept);
}

async fn remember(ctx: &ExtensionContext, address: &str) -> Result<(), String> {
    let address = address.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        put_first(&mut store["list"], &address);
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn make(ctx: &ExtensionContext, address: &str) -> CoreResult {
    remember(ctx, address).await?;
    ui::checked(sdk::copy(ctx, address).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(&format!("Copied {address}")))
}

fn mail(raw: &Value) -> Value {
    json!({
        "id": kit::id(&raw["mail_id"]),
        "from": kit::show(&raw["mail_from"]),
        "subject": html::decode(&kit::show(&raw["mail_subject"])),
        "excerpt": html::decode(&kit::show(&raw["mail_excerpt"])),
        "date": kit::show(&raw["mail_date"]),
        "read": kit::id(&raw["mail_read"]) == "1",
    })
}

fn body_text(raw: &str) -> String {
    if raw.contains('<') {
        html::markdown(raw)
    } else {
        ui::escape_markdown(&html::decode(raw)).replace("\r\n", "\n").replace('\n', "  \n")
    }
}

struct Mailboxes;

impl App for Mailboxes {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "addresses"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let address = text(screen, "address").to_owned();
        match text(screen, "kind") {
            "inbox" => {
                let found = async {
                    let (_, session) = enter(&address).await?;
                    call(&[("f", "get_email_list"), ("offset", "0")], &session).await
                };
                match found.await {
                    Ok(answer) => {
                        screen["mails"] = kit::array(&answer["list"]).iter().take(kit::ROWS).map(mail).collect();
                        screen["old"] = Value::Null;
                    }
                    // A failed look for new mail does not hide what is already there.
                    Err(fault) if screen["mails"].is_array() => screen["old"] = json!(fault.message),
                    Err(fault) => return Err(fault),
                }
                if screen["remembered"] != true {
                    remember(ctx, &address).await?;
                    screen["remembered"] = json!(true);
                }
            }
            "mail" => {
                let (_, session) = enter(&address).await?;
                let id = text(screen, "id").to_owned();
                let answer = call(&[("f", "fetch_email"), ("email_id", &id)], &session).await?;
                if !answer["mail_body"].is_string() && !answer["mail_subject"].is_string() {
                    return Err(Fault::titled("Mail Not Found", "This mail is gone. Guerrilla Mail deletes mail after one hour."));
                }
                screen["mail"] = mail(&answer);
                screen["body"] = json!(ui::bounded(&body_text(text(&answer, "mail_body")), 300_000));
            }
            _ => screen["list"] = sdk::read_store(ctx, STORE).await?["list"].clone(),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "inbox" => inbox(screen, view),
            "mail" => {
                let mail = &screen["mail"];
                let subject = ui::escape_markdown(text(mail, "subject"));
                let body = text(screen, "body");
                let markdown = format!("# {}\n\n{}", if subject.is_empty() { "No Subject" } else { &subject }, if body.is_empty() { "This mail has no text." } else { body });
                let actions = vec![
                    view.action("Copy Mail Text", "copy-text", Value::Null),
                    kit::copy(view, "Copy Sender", text(mail, "from"), "Copied the sender"),
                    kit::refresh(view),
                ];
                let rows = [("From", text(mail, "from").to_owned()), ("To", text(screen, "address").to_owned()), ("Received", text(mail, "date").to_owned())];
                Page::new("Mail", kit::detail(&markdown, &rows, actions))
            }
            _ => addresses(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "random" => {
                let address = random().await?;
                remember(ctx, &address).await?;
                ui::checked(sdk::copy(ctx, &address).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Changed("Address Copied".into(), address))
            }
            "copy-text" => {
                let plain = html::plain(text(screen, "body"));
                ui::checked(sdk::copy(ctx, &plain).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Mail Text Copied".into(), String::new()))
            }
            "forget" => {
                let address = data.as_str().unwrap_or_default().to_owned();
                let question = format!("{address} is removed from this list. Mail that is still on the way can be read again after you create the same address.");
                if !kit::confirm(ctx, "Remove this address?", &question, "Remove").await? {
                    return Ok(After::Stay);
                }
                let gone = address.clone();
                sdk::update_store(ctx, STORE, move |store| {
                    if let Some(list) = store["list"].as_array_mut() {
                        list.retain(|known| *known != gone);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Address Removed".into(), address))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn addresses(screen: &Value, view: &mut View) -> Page {
    let random = view.action("New Random Address", "random", Value::Null);
    let known = kit::array(&screen["list"]);
    if known.is_empty() {
        let hint = "Create a random address here, or run Create Email Address to choose the name.";
        return Page::new("Email Inbox", kit::list(vec![ui::empty("List.EmptyView", "No Addresses Yet", hint, &[random])], json!({})));
    }
    let rows = known
        .iter()
        .filter_map(Value::as_str)
        .map(|address| {
            let actions = vec![
                view.action("Open Inbox", "push", json!({"kind": "inbox", "address": address})),
                kit::copy(view, "Copy Address", address, &format!("Copied {address}")),
                random.clone(),
                kit::danger(view, "Remove Address", "forget", json!(address)),
            ];
            Row { id: address, title: address, icon: kit::icon("envelope", "blue"), actions, ..Row::default() }.build()
        })
        .collect();
    Page::new("Email Inbox", kit::list(rows, json!({"searchBarPlaceholder": "Search addresses"})))
}

fn inbox(screen: &Value, view: &mut View) -> Page {
    let address = text(screen, "address");
    let common = [kit::copy(view, "Copy Address", address, &format!("Copied {address}")), kit::refresh(view)];
    let mails = kit::array(&screen["mails"]);
    let old = text(screen, "old");
    let children = if mails.is_empty() {
        let hint = if old.is_empty() { format!("Mail to {address} appears here by itself.") } else { format!("Looking for new mail failed: {old}") };
        vec![ui::empty("List.EmptyView", "No Mail Yet", &hint, &common)]
    } else {
        let rows = mails
            .iter()
            .map(|mail| {
                let id = text(mail, "id");
                let mut actions = vec![view.action("Read Mail", "push", json!({"kind": "mail", "address": address, "id": id}))];
                actions.extend(common.clone());
                let subject = text(mail, "subject");
                Row {
                    id,
                    title: if subject.is_empty() { "No Subject" } else { subject },
                    subtitle: text(mail, "from"),
                    icon: kit::icon("envelope", if mail["read"] == true { "secondary" } else { "blue" }),
                    accessories: vec![kit::note(text(mail, "date"))],
                    keywords: vec![text(mail, "excerpt").to_owned()],
                    actions,
                }
                .build()
            })
            .collect();
        let title = if old.is_empty() { address.to_owned() } else { format!("{address} (not updated: {old})") };
        vec![ui::section(&title, rows)]
    };
    let mut page = Page::new(address, kit::list(children, json!({"searchBarPlaceholder": "Search mail"})));
    page.poll = Some(20_000);
    page
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "email_accounts" {
        return kit::serve(&Mailboxes, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let address = if command == "create_email_address" {
        enter(text(&payload["argumentValues"], "email")).await?.0
    } else {
        random().await?
    };
    make(ctx, &address).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert_eq!(local_part(" Test.Name@example.com "), Ok("test.name".into()));
        for bad in ["", "@x", "a b", "почта", "😀", &"a".repeat(65)] {
            assert!(local_part(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_newest_address_is_first_and_once() {
        let mut list = json!(["a", "b"]);
        put_first(&mut list, "b");
        assert_eq!(list, json!(["b", "a"]));
        let mut none = Value::Null;
        put_first(&mut none, "c");
        assert_eq!(none, json!(["c"]));
    }

    #[test]
    fn fields_may_be_numbers_or_text() {
        let one = mail(&json!({"mail_id": 1, "mail_subject": "A &amp; B", "mail_read": "1", "mail_date": "08:00:51"}));
        assert_eq!((&one["id"], &one["subject"], &one["read"]), (&json!("1"), &json!("A & B"), &json!(true)));
        assert_eq!(body_text("line *1*\r\nдва"), "line \\*1\\*  \nдва");
        assert!(address_in(&json!({"email_addr": "x"})).is_err() && address_in(&json!([])).is_err());
    }
}
