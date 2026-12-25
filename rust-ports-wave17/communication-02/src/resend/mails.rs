//! Sent and received e-mails, and the form for a new one.
use super::{date, deliver, joined, or, part, reference, Api, SITE};
use crate::{body, kit::{self, entered, text, After, Fault, Page, Row, View}};
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Body}};

/// Resend takes 40 MB for a whole mail, counted after the files became text, which adds a third.
const MOST_BYTES: u64 = 29 * 1024 * 1024;
const MOST_PEOPLE: usize = 50;
const MOST_TAGS: usize = 20;

pub async fn load(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let path = match text(screen, "kind") {
        "emails" => return api.page(screen, "emails", "/emails?limit=50").await,
        "received-emails" => return api.page(screen, "emails", "/emails/receiving?limit=50").await,
        "email" => format!("/emails/{}", part(text(screen, "id"))),
        "received" => format!("/emails/receiving/{}", part(text(screen, "id"))),
        _ => return Ok(()),
    };
    let mut email = api.get(&path).await?;
    if !email.is_object() {
        return Err(Fault::titled("Unreadable Answer", "Resend sent something that is not an e-mail."));
    }
    let content = body::markdown(text(&email, "html"), text(&email, "text"));
    // Only what is shown stays in memory.
    for field in ["html", "text", "headers", "raw"] {
        email[field] = Value::Null;
    }
    email["body"] = json!(body::cut(&content, 400_000));
    screen["email"] = email;
    Ok(())
}

// --- views --------------------------------------------------------------------------------------

fn event(email: &Value) -> Value {
    let color = match text(email, "last_event") {
        "delivered" => "green",
        "sent" => "blue",
        "bounced" => "yellow",
        "complained" => "red",
        _ => "secondary",
    };
    kit::tag(kit::title_case(text(email, "last_event")), color)
}

/// Sharing, and canceling when there is still something to cancel.
fn changes(email: &Value, id: &str, view: &mut View) -> Vec<String> {
    let mut actions = vec![view.action("Open Email in Resend Dashboard", "open", format!("{SITE}/emails/{}", part(id)))];
    kit::key(view, "o");
    actions.push(view.action("Create 48-Hour Share Link", "share", id));
    if email["last_event"] == "scheduled" {
        actions.push(kit::danger(view, "Cancel Scheduled Email", "cancel", json!(id)));
    }
    actions
}

fn sent(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for email in kit::array(&screen["emails"]) {
        let id = text(email, "id");
        let mut actions = vec![view.action("View Email", "push", json!({"kind": "email", "id": id})), kit::copy(view, "Copy ID to Clipboard", id, "ID copied")];
        actions.extend(changes(email, id, view));
        actions.push(view.action("Send New Email", "push", json!({"kind": "send"})));
        kit::key(view, "n");
        actions.push(kit::refresh(view));
        actions.push(reference(view, "emails/retrieve-email"));
        let to = joined(&email["to"]);
        let accessories = vec![event(email), date(email, "created_at")];
        rows.push(Row { id, title: or(&to, "No recipient"), subtitle: text(email, "subject"), icon: kit::icon("envelope", "secondary"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = [view.action("Send New Email", "push", json!({"kind": "send"})), kit::refresh(view), reference(view, "emails/send-email")];
        rows.push(ui::empty("List.EmptyView", "No Emails Yet", "Send one, and you can see here what became of it.", &actions));
    }
    Page::new("Emails", kit::list(rows, json!({"searchBarPlaceholder": "Search email"})))
}

fn received(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for email in kit::array(&screen["emails"]) {
        let (id, from) = (text(email, "id"), text(email, "from"));
        let actions = vec![
            view.action("Read Email", "push", json!({"kind": "received", "id": id})),
            kit::copy(view, "Copy Sender Address", from, "Address copied"),
            kit::copy(view, "Copy Email ID", id, "ID copied"),
            kit::refresh(view),
        ];
        let files = kit::array(&email["attachments"]).len();
        let accessories = vec![kit::note(if files > 0 { kit::count(files, "attachment") } else { String::new() }), date(email, "created_at")];
        rows.push(Row { id, title: or(from, "Unknown sender"), subtitle: or(text(email, "subject"), "(No Subject)"), icon: kit::icon("envelope", "blue"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = [kit::refresh(view), view.action("Learn About Receiving Email", "open", format!("{SITE}/docs/dashboard/receiving/introduction"))];
        rows.push(ui::empty("List.EmptyView", "No Received Emails", "Mails to a domain that may receive in Resend appear here.", &actions));
    }
    Page::new("Received Emails", kit::list(rows, json!({"searchBarPlaceholder": "Search received email"})))
}

fn one(screen: &Value, view: &mut View) -> Page {
    let (email, id) = (&screen["email"], text(screen, "id"));
    let subject = or(text(email, "subject"), "(No Subject)");
    let content = or(text(email, "body"), "_This email has no body._");
    let own = text(screen, "kind") == "email";
    let mut rows = vec![("ID", id.to_owned()), ("From", joined(&email["from"])), ("To", joined(&email["to"])), ("Subject", subject.to_owned())];
    rows.push((if own { "Created At" } else { "Received" }, kit::moment(text(email, "created_at"), kit::MINUTE)));
    rows.extend([("CC", joined(&email["cc"])), ("BCC", joined(&email["bcc"])), ("Reply To", joined(&email["reply_to"]))]);
    let mut actions = vec![];
    if own {
        rows.push(("Last Event", kit::title_case(text(email, "last_event"))));
        actions.push(kit::copy(view, "Copy ID to Clipboard", id, "ID copied"));
        actions.extend(changes(email, id, view));
    } else {
        for file in kit::array(&email["attachments"]).iter().filter(|file| file.is_object()).take(50) {
            let name = or(text(file, "filename"), "Unnamed attachment");
            rows.push(("Attachment", format!("{name} ({})", kit::size(file["size"].as_u64().unwrap_or_default()))));
            actions.push(view.action(&format!("Open {}", kit::short(name, 60)), "attachment", kit::id(&file["id"])));
        }
        actions.push(kit::copy(view, "Copy Sender Address", &joined(&email["from"]), "Address copied"));
        actions.push(kit::copy(view, "Copy Email ID", id, "ID copied"));
    }
    actions.push(kit::refresh(view));
    Page::new(subject, kit::detail(content, &rows, actions))
}

fn sender(preferences: &Value) -> String {
    let (name, address) = (text(preferences, "sender_name").trim(), text(preferences, "sender_email").trim());
    if name.is_empty() || address.is_empty() { address.to_owned() } else { format!("{name} <{address}>") }
}

fn tags(screen: &Value) -> usize {
    screen["tags"].as_u64().and_then(|count| usize::try_from(count).ok()).unwrap_or_default().min(MOST_TAGS)
}

fn compose(preferences: &Value, screen: &Value, view: &mut View) -> Page {
    let count = tags(screen);
    // These two send the form as well, so that nothing that was typed is lost.
    let mut actions = vec![view.submit("Send Email", "send", Value::Null), view.submit("Add Tag", "tag", json!(1))];
    kit::key(view, "t");
    if count > 0 {
        actions.push(view.submit("Remove Tag", "tag", json!(-1)));
    }
    actions.push(reference(view, "emails/send-email"));
    let input = |kind: &str, id: &str, title: &str, value: &str, hint: &str| kit::field(kind, id, title, screen, json!(value), json!({"placeholder": hint}));
    let mut fields = vec![
        input("TextField", "from", "From", &sender(preferences), "Your Name <sender@example.com>"),
        input("TextArea", "to", "To", "", "Addresses separated by commas"),
        input("TextField", "subject", "Subject", "", "What it is about"),
        input("TextField", "bcc", "BCC", "", "Addresses separated by commas"),
        input("TextField", "cc", "CC", "", "Addresses separated by commas"),
        input("TextField", "reply_to", "Reply To", "", "Addresses separated by commas"),
        input("TextArea", "html", "HTML Message", "", "<p>Hello!</p>"),
        input("TextArea", "text", "Text Message", "", "Hello!"),
        kit::field("FilePicker", "attachments", "Attachments", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseFiles": true, "canChooseDirectories": false})),
        input("TextField", "hostedAttachmentUrl", "Attachment URL", "", "https://example.com/file.pdf"),
        kit::describe("", "Enter HTML, text or both. The files of one mail may have about 29 MB together. Resend fetches the file behind the URL itself."),
    ];
    for index in 0..count {
        fields.push(input("TextField", &format!("name_{index}"), &format!("Tag {} Name", index + 1), "", "category"));
        fields.push(input("TextField", &format!("value_{index}"), &format!("Tag {} Value", index + 1), "", "newsletter"));
    }
    Page::new("Send Email", kit::form(fields, actions))
}

pub fn draw(preferences: &Value, screen: &Value, view: &mut View) -> Page {
    match text(screen, "kind") {
        "emails" => sent(screen, view),
        "received-emails" => received(screen, view),
        "send" => compose(preferences, screen, view),
        _ => one(screen, view),
    }
}

// --- sending ------------------------------------------------------------------------------------

/// The mail in the form, without its files, or what is wrong with it.
fn checked(payload: &Value, count: usize) -> Result<Value, Vec<(String, String)>> {
    let mut errors = vec![];
    let mut mail = json!({"subject": ui::clean_line(entered(payload, "subject"), 2000)});
    let from = kit::addresses(entered(payload, "from")).ok().filter(|from| from.len() == 1);
    match from {
        Some(from) => mail["from"] = json!(from[0]),
        None => errors.push(("from".to_owned(), "Enter one address, like Jane <jane@example.com>".to_owned())),
    }
    for field in ["to", "cc", "bcc", "reply_to"] {
        match kit::addresses(entered(payload, field)) {
            Ok(people) if people.len() > MOST_PEOPLE => errors.push((field.into(), format!("Resend takes at most {MOST_PEOPLE} addresses"))),
            Ok(people) if people.is_empty() && field == "to" => errors.push((field.into(), "Enter an address".into())),
            Ok(people) if people.is_empty() => {}
            Ok(people) => mail[field] = json!(people),
            Err(error) => errors.push((field.into(), error)),
        }
    }
    if text(&mail, "subject").is_empty() {
        errors.push(("subject".into(), "Enter a subject".into()));
    }
    for field in ["html", "text"] {
        let raw = text(&payload["formValues"], field);
        if !raw.trim().is_empty() {
            mail[field] = json!(raw);
        }
    }
    if mail["html"].is_null() && mail["text"].is_null() {
        errors.push(("text".into(), "Enter a message here or as HTML".into()));
    }
    let good = |raw: &str| !raw.is_empty() && raw.len() <= 256 && raw.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    let mut tags = vec![];
    for index in 0..count {
        let (name, value) = (entered(payload, &format!("name_{index}")), entered(payload, &format!("value_{index}")));
        for (field, raw) in [("name", name), ("value", value)] {
            if !good(raw) {
                errors.push((format!("{field}_{index}"), "Use letters, digits, _ and -".into()));
            }
        }
        tags.push(json!({"name": name, "value": value}));
    }
    if !tags.is_empty() {
        mail["tags"] = tags.into();
    }
    if errors.is_empty() { Ok(mail) } else { Err(errors) }
}

async fn files(paths: Vec<String>) -> Result<Vec<Value>, String> {
    let work = move || {
        let mut left = MOST_BYTES;
        let mut found = vec![];
        for path in paths.iter().map(Path::new) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let unreadable = || format!("“{}” could not be read", ui::clean_line(&name, 100));
            let size = path.metadata().ok().filter(|about| about.is_file()).ok_or_else(unreadable)?.len();
            left = left.checked_sub(size).ok_or("The attachments are too large for one mail")?;
            let bytes = std::fs::read(path).map_err(|_| unreadable())?;
            found.push(json!({"filename": name, "content": base64::engine::general_purpose::STANDARD.encode(bytes)}));
        }
        Ok(found)
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the files was interrupted")?
}

async fn send(ctx: &ExtensionContext, api: &Api, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let hosted = entered(payload, "hostedAttachmentUrl");
    let link = web::safe_link(hosted).filter(|link| link.starts_with("https://"));
    let mail = checked(payload, tags(screen)).and_then(|mail| if hosted.is_empty() || link.is_some() { Ok(mail) } else { Err(vec![("hostedAttachmentUrl".into(), "Enter an address that starts with https://".into())]) });
    let mut mail = match mail {
        Ok(mail) => mail,
        Err(errors) => {
            let errors: Vec<(&str, String)> = errors.iter().map(|(field, error)| (field.as_str(), error.clone())).collect();
            return Err(kit::invalid(screen, payload, &errors));
        }
    };
    kit::typed(screen, payload);
    let mut attachments = files(kit::files(payload, "attachments")).await?;
    if let Some(link) = link {
        let name = url::Url::parse(&link).ok().and_then(|url| url.path_segments()?.next_back().map(str::to_owned)).unwrap_or_default();
        attachments.push(json!({"filename": or(&name, "attachment"), "path": link}));
    }
    let mut question = format!("To: {}\nSubject: {}", kit::short(&joined(&mail["to"]), 400), kit::short(text(&mail, "subject"), 200));
    for (word, field) in [("CC", "cc"), ("BCC", "bcc")] {
        if !mail[field].is_null() {
            question.push_str(&format!("\n{word}: {}", kit::short(&joined(&mail[field]), 200)));
        }
    }
    if !attachments.is_empty() {
        question.push_str(&format!("\n{}", kit::count(attachments.len(), "attachment")));
        mail["attachments"] = attachments.into();
    }
    match deliver(ctx, api, screen, "/emails", ("Send This Email?", &question), mail).await? {
        Some(answer) => Ok(After::Done("Email Sent".into(), kit::id(&answer["id"]))),
        None => Ok(After::Redraw),
    }
}

pub async fn act(ctx: &ExtensionContext, api: &Api, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "send" => send(ctx, api, payload, screen).await,
        "tag" => {
            kit::typed(screen, payload);
            let count = tags(screen);
            screen["tags"] = json!(if data.as_i64() == Some(1) { (count + 1).min(MOST_TAGS) } else { count.saturating_sub(1) });
            Ok(After::Redraw)
        }
        "share" => {
            if !kit::confirm(ctx, "Create a Public Link?", "Everyone with the link can read this e-mail for 48 hours.", "Create Link").await? {
                return Ok(After::Redraw);
            }
            let path = format!("/emails/{}/share", part(data.as_str().unwrap_or_default()));
            let answer = api.send(Method::POST, &path, Body::Json(json!({"expires_in": "48 hours"}))).await?;
            let link = web::safe_link(text(&answer, "url")).ok_or("Resend did not send a link")?;
            ui::checked(sdk::copy(ctx, &link).await?, "The link was created, but could not be copied")?;
            Ok(After::Said("Share Link Copied".into(), "It works for 48 hours.".into()))
        }
        "cancel" => {
            if !kit::confirm(ctx, "Cancel This Email?", "It is scheduled and will not be sent any more.", "Cancel Email").await? {
                return Ok(After::Redraw);
            }
            api.send(Method::POST, &format!("/emails/{}/cancel", part(data.as_str().unwrap_or_default())), Body::Empty).await?;
            Ok(After::Changed("Email Canceled".into(), String::new()))
        }
        _ => {
            let path = format!("/emails/receiving/{}/attachments/{}", part(text(screen, "id")), part(data.as_str().unwrap_or_default()));
            let answer = api.get(&path).await?;
            ui::open_url(ctx, text(&answer, "download_url")).await?;
            Ok(After::Redraw)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_a_mail() {
        let form = json!({"formValues": {"from": "Jane <j@a.example>", "to": "a@b.example, c@d.example", "cc": "", "subject": "Hi", "text": "Hello\n", "name_0": "kind", "value_0": "test"}});
        assert_eq!(checked(&form, 1).unwrap(), json!({"from": "Jane <j@a.example>", "to": ["a@b.example", "c@d.example"], "subject": "Hi", "text": "Hello\n", "tags": [{"name": "kind", "value": "test"}]}));
        let errors = checked(&json!({"formValues": {"from": "a@b.example, c@d.example", "bcc": "x", "name_0": "a b"}}), 1).unwrap_err();
        let fields: Vec<&str> = errors.iter().map(|(field, _)| field.as_str()).collect();
        assert_eq!(fields, ["from", "to", "bcc", "subject", "text", "name_0", "value_0"]);
        assert_eq!(sender(&json!({"sender_name": "Jane", "sender_email": " j@a.example "})), "Jane <j@a.example>");
        assert_eq!((sender(&json!({"sender_name": "Jane"})), sender(&json!({"sender_email": "j@a.example"}))), (String::new(), "j@a.example".into()));
    }

    #[test]
    fn a_mail_shows_its_details() {
        let screen = json!({"kind": "received", "id": "m1", "email": {"from": "a@b.example", "to": ["c@d.example"], "body": "Hi", "attachments": [{"id": "f1", "filename": "a.pdf", "size": 2048}, 5]}});
        let page = one(&screen, &mut View::default());
        assert!(page.root["metadata"].to_string().contains("a.pdf (2.0 KB)"));
    }
}
