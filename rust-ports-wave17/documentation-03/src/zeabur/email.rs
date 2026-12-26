//! Sends a message through Zeabur Email, now or at a later time.
use crate::kit::{self, text, After, Fault, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{Local, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.zeabur.com/api/v1/zsend/emails";
const MOST_PEOPLE: usize = 50;
const MOST_FILES: usize = 10;
const LARGEST_FILE: u64 = 10 * 1024 * 1024;
const KINDS: [(&str, &str); 24] = [
    ("pdf", "application/pdf"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
    ("txt", "text/plain"),
    ("csv", "text/csv"),
    ("html", "text/html"),
    ("css", "text/css"),
    ("js", "application/javascript"),
    ("json", "application/json"),
    ("xml", "application/xml"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
];

pub fn draw(screen: &Value, view: &mut View) -> (String, Value) {
    let later = screen["later"] == true;
    let send = view.submit(if later { "Schedule Email" } else { "Send Email" }, "send-email", Value::Null);
    let callback = kit::live(view, "later", "later", Value::Null);
    let line = |id: &str, title: &str, hint: &str, info: &str| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": hint, "info": info}));
    let gap = || ui::node("Form.Separator", json!({}), vec![]);
    let mut fields = vec![
        line("from", "From", "sender@your-domain.example", "The domain must be verified in Zeabur Email"),
        line("to", "To", "one@example.com, two@example.com", "Addresses with commas between them"),
        line("subject", "Subject", "What it is about", "At most 998 characters"),
        gap(),
        kit::field("TextArea", "html", "HTML Content", screen, json!(""), json!({"placeholder": "<h1>Hello!</h1>", "info": "HTML or text is needed"})),
        kit::field("TextArea", "text", "Text Content", screen, json!(""), json!({"placeholder": "Hello!", "info": "For programs that do not show HTML"})),
        gap(),
        line("cc", "CC (Optional)", "cc@example.com", "Addresses with commas between them"),
        line("bcc", "BCC (Optional)", "bcc@example.com", "Addresses with commas between them"),
        line("replyTo", "Reply To (Optional)", "reply@your-domain.example", "Addresses with commas between them"),
        gap(),
        kit::field("Checkbox", "enableSchedule", "", screen, json!(later), json!({"label": "Schedule for later", "value": later, "actionId": callback})),
    ];
    if later {
        fields.push(kit::field("DatePicker", "scheduledAt", "Send At", screen, json!(""), json!({"type": "datetime", "placeholder": "2026-12-31 14:30", "info": "A time in the future"})));
    }
    fields.extend([
        gap(),
        kit::field("FilePicker", "attachments", "Attachments (Optional)", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseDirectories": false, "info": "At most 10 files with at most 10 MB each"})),
        line("tags", "Tags (Optional)", "campaign:newsletter, user_id:12345", "name:value pairs with commas between them"),
    ]);
    ("Send Email".into(), kit::form(fields, vec![send]))
}

fn is_address(raw: &str) -> bool {
    let Some((name, domain)) = raw.split_once('@') else { return false };
    let dotted = domain.char_indices().any(|(at, c)| c == '.' && at > 0 && at + 1 < domain.len());
    !name.is_empty() && dotted && !domain.contains('@') && !raw.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn addresses(raw: &str) -> Result<Vec<String>, String> {
    let all: Vec<String> = raw.split(',').map(|one| one.trim().to_owned()).filter(|one| !one.is_empty()).collect();
    match all.iter().find(|one| !is_address(one)) {
        Some(bad) => Err(format!("{bad} is not an email address")),
        None => Ok(all),
    }
}

fn tags(raw: &str) -> Result<Map<String, Value>, String> {
    let mut tags = Map::new();
    for pair in raw.split(',').map(str::trim).filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once(':').filter(|(name, _)| !name.trim().is_empty()).ok_or_else(|| format!("Write \"{pair}\" as name:value"))?;
        tags.insert(name.trim().into(), json!(value.trim()));
    }
    Ok(tags)
}

/// The message without its attachments, or the fields that are wrong.
fn message(payload: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let mut body = Map::new();
    let from = kit::typed(payload, "from");
    if !from.contains('@') {
        errors.push(("from", "Write the address of the sender".to_owned()));
    }
    body.insert("from".into(), json!(from));
    let mut people = 0;
    for (field, name) in [("to", "to"), ("cc", "cc"), ("bcc", "bcc"), ("replyTo", "reply_to")] {
        match addresses(&kit::typed_text(payload, field).replace('\n', ",")) {
            Ok(list) => {
                people += if field == "replyTo" { 0 } else { list.len() };
                if field == "to" && list.is_empty() {
                    errors.push((field, "Write at least one address".to_owned()));
                }
                if !list.is_empty() {
                    body.insert(name.into(), json!(list));
                }
            }
            Err(error) => errors.push((field, error)),
        }
    }
    if people > MOST_PEOPLE {
        errors.push(("to", format!("{people} recipients are too many. At most {MOST_PEOPLE} can get one message")));
    }
    let subject = kit::typed(payload, "subject");
    if subject.is_empty() || text(&payload["formValues"], "subject").chars().count() > 998 {
        errors.push(("subject", "A subject of 1 to 998 characters is needed".to_owned()));
    }
    body.insert("subject".into(), json!(subject));
    for name in ["html", "text"] {
        let content = kit::typed_text(payload, name);
        if !content.is_empty() {
            body.insert(name.into(), json!(content));
        }
    }
    if !body.contains_key("html") && !body.contains_key("text") {
        errors.push(("text", "Write the message as text or as HTML".to_owned()));
    }
    match tags(&kit::typed(payload, "tags")) {
        Ok(tags) if tags.is_empty() => {}
        Ok(tags) => drop(body.insert("tags".into(), tags.into())),
        Err(error) => errors.push(("tags", error)),
    }
    if kit::ticked(payload, "enableSchedule") {
        match kit::clock(&kit::typed(payload, "scheduledAt")).filter(|at| *at > Local::now()) {
            Some(at) => drop(body.insert("scheduled_at".into(), json!(at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true)))),
            None => errors.push(("scheduledAt", "Write a time in the future as 2026-12-31 14:30".to_owned())),
        }
    }
    if errors.is_empty() { Ok(body.into()) } else { Err(errors) }
}

fn attach(paths: &[String]) -> Result<Vec<Value>, String> {
    if paths.len() > MOST_FILES {
        return Err(format!("At most {MOST_FILES} files can be attached"));
    }
    let mut files = vec![];
    for path in paths {
        let path = Path::new(path);
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let about = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).ok_or_else(|| format!("{name} is not a file that can be read"))?;
        if about.len() > LARGEST_FILE {
            return Err(format!("{name} is larger than 10 MB"));
        }
        let bytes = std::fs::read(path).map_err(|_| format!("{name} could not be read"))?;
        let end = path.extension().map(|end| end.to_string_lossy().to_lowercase()).unwrap_or_default();
        let kind = KINDS.iter().find(|(known, _)| *known == end).map_or("application/octet-stream", |(_, kind)| kind);
        files.push(json!({"filename": name, "content": STANDARD.encode(bytes), "content_type": kind}));
    }
    Ok(files)
}

fn key(preferences: &Value) -> Result<&str, Fault> {
    kit::setting(preferences, "zeaburEmailApiKey").filter(|key| kit::printable(key)).ok_or_else(|| Fault::setup("Email API Key Needed", "Put the API key of Zeabur Email into the settings of this command. It starts with zs_."))
}

pub fn ready(preferences: &Value) -> Result<(), Fault> {
    key(preferences).map(drop)
}

/// Asks, then sends the message once.
pub async fn send(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let key = key(&payload["preferences"])?;
    let mut body = match message(payload) {
        Ok(body) => body,
        Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
    };
    let paths: Vec<String> = kit::array(&payload["formValues"]["attachments"]).iter().filter_map(|path| path.as_str().map(str::to_owned)).collect();
    let files = match kit::blocking(move || attach(&paths)).await? {
        Ok(files) => files,
        Err(error) => return Err(kit::invalid(screen, payload, &[("attachments", error)])),
    };
    kit::keep_typed(screen, payload);
    let count = |name: &str| kit::array(&body[name]).len();
    let to: Vec<String> = kit::array(&body["to"]).iter().map(kit::show).collect();
    let mut question = format!("From: {}\nTo: {}\nSubject: {}", kit::show(&body["from"]), to.join(", "), kit::show(&body["subject"]));
    for (name, title) in [("cc", "CC"), ("bcc", "BCC")] {
        if count(name) > 0 {
            question += &format!("\n{title}: {}", kit::array(&body[name]).iter().map(kit::show).collect::<Vec<_>>().join(", "));
        }
    }
    if !files.is_empty() {
        question += &format!("\nAttachments: {}", files.iter().map(|file| kit::show(&file["filename"])).collect::<Vec<_>>().join(", "));
    }
    let later = body["scheduled_at"].is_string();
    if later {
        question += &format!("\nTime: {}", kit::when(&body["scheduled_at"]));
    }
    let (title, button) = if later { ("Schedule this email?", "Schedule") } else { ("Send this email?", "Send") };
    if !kit::confirm(ctx, title, &question, button).await? {
        return Ok(After::Redraw);
    }
    if let Some(body) = body.as_object_mut().filter(|_| !files.is_empty()) {
        body.insert("attachments".into(), files.into());
    }
    let url = if later { format!("{API}/schedule") } else { API.to_owned() };
    let reply = Request::post(url, body).bearer(key).limit(256 * 1024).timeout(100).send().await;
    let reply = reply.map_err(|error| Fault::titled("No Answer", format!("{}. It is not certain whether the email was sent, so look into Zeabur Email before you send it again.", error.trim_end_matches('.'))))?;
    let answer = reply.json().unwrap_or_default();
    if !reply.ok() {
        let reason = [&answer["message"], &answer["error"]].into_iter().map(kit::show).find(|said| !said.is_empty()).map(|said| ui::clean_line(&said, 300));
        return Err(match reply.status {
            401 => Fault::setup("Email API Key Not Accepted", "Zeabur Email does not accept this key. Check it in the settings of this command."),
            429 => Fault::titled("Limit Reached", reason.unwrap_or_else(|| "Your daily number of emails is used up.".into())),
            status => Fault::titled("Email Not Sent", reason.unwrap_or_else(|| format!("Zeabur Email answered with HTTP {status}."))),
        });
    }
    let status = kit::show(&answer["status"]);
    let status = if status.is_empty() { String::new() } else { format!(" (status: {status})") };
    Ok(After::Left(format!("{}{status}", if later { "Email scheduled" } else { "Email sent" })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(extra: Value) -> Value {
        let mut values = json!({"from": "a@b.example", "to": "c@d.example, e@f.example", "subject": " Привет 👋 ", "text": "Hi"});
        for (name, value) in extra.as_object().unwrap() {
            values[name] = value.clone();
        }
        json!({"formValues": values})
    }

    #[test]
    fn a_message_has_only_what_was_filled_in() {
        assert_eq!(message(&form(json!({}))).unwrap(), json!({"from": "a@b.example", "to": ["c@d.example", "e@f.example"], "subject": "Привет 👋", "text": "Hi"}));
        let made = message(&form(json!({"cc": "g@h.example", "replyTo": "r@h.example", "tags": "a:1:2, b:", "enableSchedule": true, "scheduledAt": "2999-01-02T03:04:05Z"}))).unwrap();
        assert_eq!((&made["cc"], &made["reply_to"], &made["tags"]), (&json!(["g@h.example"]), &json!(["r@h.example"]), &json!({"a": "1:2", "b": ""})));
        assert_eq!(made["scheduled_at"], "2999-01-02T03:04:05.000Z");
    }

    #[test]
    fn wrong_fields_are_named() {
        let wrong = |extra: Value| message(&form(extra)).unwrap_err()[0].0;
        assert_eq!([wrong(json!({"from": "a"})), wrong(json!({"to": ""})), wrong(json!({"to": "a@b"})), wrong(json!({"subject": " "}))], ["from", "to", "to", "subject"]);
        assert_eq!([wrong(json!({"text": " "})), wrong(json!({"tags": "x"})), wrong(json!({"bcc": "привет"}))], ["text", "tags", "bcc"]);
        assert_eq!(wrong(json!({"to": vec!["a@b.example"; 51].join(",")})), "to");
        assert_eq!(wrong(json!({"subject": "ы".repeat(999)})), "subject");
        for time in ["", "2020-01-01 10:00", "soon"] {
            assert_eq!(wrong(json!({"enableSchedule": true, "scheduledAt": time})), "scheduledAt");
        }
    }

    #[test]
    fn addresses_are_checked_like_the_original() {
        assert!(["a@b.cd", "имя@домен.рф", "a+b@c.d.e"].iter().all(|good| is_address(good)));
        assert!(["", "a", "a@b", "a@.b", "a@b.", "a b@c.de", "a@b@c.de", "@b.cd"].iter().all(|bad| !is_address(bad)));
    }

    #[test]
    fn files_are_checked_before_they_are_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Отчёт.PDF");
        std::fs::write(&path, "x").unwrap();
        let path = path.to_string_lossy().into_owned();
        assert_eq!(attach(&[path.clone()]).unwrap(), [json!({"filename": "Отчёт.PDF", "content": "eA==", "content_type": "application/pdf"})]);
        assert!(attach(&vec![path; 11]).is_err() && attach(&[folder.path().to_string_lossy().into_owned()]).is_err() && attach(&["/srv/none".into()]).is_err());
    }
}
