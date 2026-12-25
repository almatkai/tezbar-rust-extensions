//! Inboxes of Resend: folders, search, whole threads and answers.
use super::{date, deliver, joined, or, part, Api, SITE};
use crate::{body, kit::{self, text, After, Fault, Page, Row, View}};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Body};

const FOLDERS: [(&str, &str); 5] = [("inbox", "Inbox"), ("sent", "Sent"), ("archive", "Archive"), ("spam", "Spam"), ("trash", "Trash")];
/// Resend gives at most this many mails of a thread at once.
const MOST_MAILS: usize = 100;
/// For all mails of a thread together.
const LONGEST: usize = 380_000;

fn threads_path(screen: &Value) -> String {
    format!("/inboxes/{}/threads", part(text(&screen["inbox"], "id")))
}

pub async fn load(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    match text(screen, "kind") {
        "inboxes" => api.page(screen, "inboxes", "/inboxes").await,
        "threads" => {
            let query = text(screen, "query").trim();
            let folder = text(screen, "folder");
            let path = if query.is_empty() {
                kit::address(&threads_path(screen), &[("folders", folder)])
            } else {
                kit::address(&format!("{}/search", threads_path(screen)), &[("folders", folder), ("query", query)])
            };
            api.page(screen, "threads", &path).await
        }
        "thread" => {
            let path = format!("{}/{}", threads_path(screen), part(text(&screen["thread"], "id")));
            let answer = api.get(&format!("{path}/emails?limit={MOST_MAILS}")).await?;
            let mails = kit::objects(&answer["data"]);
            let room = LONGEST / mails.len().max(1);
            let slim = |mail: &Value| {
                let words = text(mail, "text");
                let content = if words.trim().is_empty() { body::markdown(text(mail, "html"), "") } else { body::from_text(words) };
                let shown = body::cut(&content, room);
                json!({
                    "id": kit::id(&mail["id"]), "own": mail["direction"] == "outbound", "from": joined(&mail["from"]), "to": joined(&mail["to"]), "cc": joined(&mail["cc"]),
                    "at": mail["received_at"], "subject": mail["subject"], "body": shown, "cut": shown.len() < content.len(),
                    "files": kit::array(&mail["attachments"]).iter().map(|file| or(text(file, "filename"), "Unnamed").to_owned()).take(50).collect::<Vec<_>>().join(", "),
                })
            };
            screen["mails"] = mails.iter().map(slim).collect();
            screen["partial"] = json!(answer["has_more"] == true);
            if screen["thread"]["read"] == false {
                let marked = api.send(Method::PATCH, &path, Body::Json(json!({"read": true}))).await;
                screen["unmarked"] = json!(marked.is_err());
                screen["thread"]["read"] = json!(marked.is_ok());
                screen["touched"] = json!(marked.is_ok());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

// --- views --------------------------------------------------------------------------------------

fn inboxes(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for inbox in kit::array(&screen["inboxes"]) {
        let (id, address) = (text(inbox, "id"), text(inbox, "email_address"));
        let name = or(text(inbox, "name"), address);
        let about = json!({"id": id, "name": name, "address": address});
        let actions = vec![
            view.action("Open Inbox", "push", json!({"kind": "threads", "server": true, "folder": "inbox", "inbox": about})),
            kit::copy(view, "Copy Email Address", address, "Address copied"),
            kit::copy(view, "Copy Inbox ID", id, "ID copied"),
            kit::refresh(view),
        ];
        let unread = inbox["unread"].as_u64().unwrap_or_default();
        let accessories = vec![if unread > 0 { kit::tag(format!("{unread} unread"), "blue") } else { Value::Null }, date(inbox, "last_received")];
        rows.push(Row { id, title: name, subtitle: if name == address { "" } else { address }, icon: kit::icon("envelope", "blue"), accessories, keywords: vec![address.to_owned()], actions }.build());
    }
    if rows.is_empty() {
        let actions = [view.action("Open Inboxes in Resend", "open", format!("{SITE}/inboxes")), kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Inboxes", "Create an inbox in the Resend dashboard. Then you can read and answer mails here.", &actions));
    }
    Page::new("Inboxes", kit::list(rows, json!({"searchBarPlaceholder": "Search inboxes"})))
}

fn threads(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for thread in kit::array(&screen["threads"]) {
        let (id, read) = (text(thread, "id"), thread["read"] != false);
        let folder = or(text(thread, "folder"), text(screen, "folder"));
        let subject = or(text(thread, "subject"), "(No Subject)");
        let about = json!({"id": id, "subject": subject, "read": read});
        let mut actions = vec![view.action("Read Thread", "push", json!({"kind": "thread", "inbox": screen["inbox"], "thread": about}))];
        actions.push(kit::copy(view, "Copy Thread ID", id, "ID copied"));
        actions.push(view.action(if read { "Mark as Unread" } else { "Mark as Read" }, "change", json!({"id": id, "change": {"read": !read}})));
        kit::key(view, "u");
        let (title, target) = if folder == "inbox" { ("Archive Thread", "archive") } else { ("Move to Inbox", "inbox") };
        actions.push(view.action(title, "change", json!({"id": id, "change": {"folder": target}})));
        kit::key(view, "e");
        if folder != "trash" {
            actions.push(kit::danger(view, "Move to Trash", "change", json!({"id": id, "subject": subject, "change": {"folder": "trash"}})));
        }
        actions.push(kit::refresh(view));
        let mut accessories: Vec<Value> = kit::array(&thread["labels"]).iter().take(5).map(|label| kit::tag(ui::clean_line(text(label, "name"), 60), "secondary")).collect();
        if thread["has_attachment"] == true {
            accessories.push(kit::note("Attachment"));
        }
        let count = thread["email_count"].as_u64().unwrap_or_default();
        accessories.push(kit::note(if count > 1 { format!("{count} emails") } else { String::new() }));
        accessories.push(date(thread, "received_at"));
        let icon = if read { kit::icon("envelope", "secondary") } else { kit::icon("circle-filled", "blue") };
        rows.push(Row { id, title: subject, subtitle: text(thread, "from"), icon, accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let again = kit::refresh(view);
        let title = if text(screen, "query").is_empty() { "No Threads in This Folder" } else { "No Matching Threads" };
        rows.push(ui::empty("List.EmptyView", title, "", &[again]));
    }
    let folders = view.dropdown("Folder", text(screen, "folder"), "folder", FOLDERS.into_iter());
    let inbox = &screen["inbox"];
    let props = json!({"searchBarPlaceholder": format!("Search {}", text(inbox, "address")), "searchBarAccessory": folders});
    Page::new(or(text(inbox, "name"), "Inbox"), kit::list(rows, props))
}

/// The mail an answer goes to: the last one from somebody else.
fn latest(screen: &Value) -> Option<&Value> {
    let mails = kit::array(&screen["mails"]);
    mails.iter().rev().find(|mail| mail["own"] == false).or(mails.last())
}

fn thread(screen: &Value, view: &mut View) -> Page {
    let subject = or(text(&screen["thread"], "subject"), "(No Subject)");
    let mut parts = vec![format!("# {}", ui::escape_markdown(subject))];
    for mail in kit::array(&screen["mails"]) {
        let from = if mail["own"] == true { "You" } else { text(mail, "from") };
        let mut lines = vec![format!("**{}** · {}", ui::escape_markdown(from), kit::moment(text(mail, "at"), kit::MINUTE))];
        for (word, field) in [("To", "to"), ("CC", "cc"), ("Attachments", "files")] {
            if !text(mail, field).is_empty() {
                lines.push(format!("{word}: {}", ui::escape_markdown(&kit::short(text(mail, field), 500))));
            }
        }
        let rest = if mail["cut"] == true { "\n\n_The rest is only shown in Resend._" } else { "" };
        parts.push(format!("{}\n\n{}{rest}", lines.join("  \n"), or(text(mail, "body"), "_This email has no body._")));
    }
    if screen["partial"] == true {
        parts.push(format!("_These are the first {MOST_MAILS} emails. The others are only shown in Resend._"));
    }
    if screen["unmarked"] == true {
        parts.push("_Resend could not mark this thread as read._".into());
    }
    let mut actions = vec![];
    if let Some(mail) = latest(screen) {
        let about = json!({"id": mail["id"], "from": mail["from"], "subject": or(text(mail, "subject"), subject)});
        for (title, all) in [("Reply", false), ("Reply All", true)] {
            actions.push(view.action(title, "push", json!({"kind": "reply", "inbox": screen["inbox"], "thread": screen["thread"], "mail": about, "all": all})));
        }
    }
    actions.push(kit::copy(view, "Copy Thread ID", text(&screen["thread"], "id"), "ID copied"));
    actions.push(view.action("Open Inboxes in Resend", "open", format!("{SITE}/inboxes")));
    actions.push(kit::refresh(view));
    Page::new(subject, kit::detail(&parts.join("\n\n---\n\n"), &[], actions))
}

fn receivers(screen: &Value) -> String {
    let from = or(text(&screen["mail"], "from"), "the sender");
    if screen["all"] == true { format!("{from} and everyone in the thread") } else { from.to_owned() }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "kind") {
        "inboxes" => inboxes(screen, view),
        "threads" => threads(screen, view),
        "thread" => thread(screen, view),
        _ => {
            let submit = view.submit("Send Reply", "reply", Value::Null);
            let fields = vec![
                kit::describe("To", &receivers(screen)),
                kit::describe("Subject", or(text(&screen["mail"], "subject"), "(No Subject)")),
                kit::field("TextArea", "text", "Message", screen, json!(""), json!({"placeholder": "Write your answer"})),
            ];
            Page::new(if screen["all"] == true { "Reply All" } else { "Reply" }, kit::form(fields, vec![submit]))
        }
    }
}

pub async fn act(ctx: &ExtensionContext, api: &Api, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "folder" => {
            screen["folder"] = json!(or(kit::choice(payload), "inbox"));
            Ok(After::Reload)
        }
        "change" => {
            let change = &data["change"];
            if change["folder"] == "trash" && !kit::confirm(ctx, "Move to Trash?", &format!("The thread “{}”", text(data, "subject")), "Move to Trash").await? {
                return Ok(After::Redraw);
            }
            api.send(Method::PATCH, &format!("{}/{}", threads_path(screen), part(text(data, "id"))), Body::Json(change.clone())).await?;
            let said = match change["read"].as_bool() {
                Some(true) => "Marked as Read".to_owned(),
                Some(false) => "Marked as Unread".to_owned(),
                None => format!("Moved to {}", kit::title_case(text(change, "folder"))),
            };
            Ok(After::Changed(said, String::new()))
        }
        _ => {
            let words = kit::entered(payload, "text").to_owned();
            if words.is_empty() {
                return Err(kit::invalid(screen, payload, &[("text", "Write something first".into())]));
            }
            kit::typed(screen, payload);
            let path = format!("{}/{}/emails/{}/reply", threads_path(screen), part(text(&screen["thread"], "id")), part(text(&screen["mail"], "id")));
            let mut body = json!({"text": words});
            if screen["all"] == true {
                body["reply_all"] = json!(true);
            }
            let question = format!("To: {}\n\n{}", kit::short(&receivers(screen), 300), kit::short(&words, 600));
            Ok(match deliver(ctx, api, screen, &path, ("Send This Reply?", &question), body).await? {
                Some(_) => After::Done("Reply Sent".into(), receivers(screen)),
                None => After::Redraw,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_goes_to_the_last_mail_of_somebody_else() {
        let mail = |id: &str, own: bool| json!({"id": id, "own": own});
        assert_eq!(latest(&json!({"mails": [mail("1", false), mail("2", false), mail("3", true)]})).unwrap()["id"], "2");
        assert_eq!(latest(&json!({"mails": [mail("1", true)]})).unwrap()["id"], "1");
        assert!(latest(&json!({})).is_none());
        assert_eq!(receivers(&json!({"mail": {"from": "a@b.example"}, "all": true})), "a@b.example and everyone in the thread");
    }
}
