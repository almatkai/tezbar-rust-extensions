//! Mail.tm client and the message screen shared by Mailsy and TempMail.
//!
//! The address, its generated password and its token live in the extension's private store.
//! They are never put in a view, an action or an error.
use crate::{files, html_text};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request, JSON_LIMIT},
};

pub const SITE: &str = "https://mail.tm/";
const API: &str = "https://api.mail.tm";
const STORE: &str = "mailbox";
const MAX_MESSAGES: usize = 100;
const MAX_FILE: usize = 50 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// There is no usable mailbox: none was made, or Mail.tm no longer knows it.
    Gone,
    Other(String),
}

impl From<String> for Fail {
    fn from(reason: String) -> Self {
        Fail::Other(reason)
    }
}

impl Fail {
    pub fn text(self) -> String {
        match self {
            Fail::Gone => "This mailbox no longer exists on Mail.tm. Create a new address to continue.".into(),
            Fail::Other(reason) => reason,
        }
    }
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Mail.tm answers with a Hydra collection, or a bare array if it ever drops that format.
fn members(value: &Value) -> &[Value] {
    if value.is_array() {
        list(value)
    } else {
        list(&value["hydra:member"])
    }
}

/// Identifiers become part of an address and a file name.
fn checked_id(id: &str) -> Result<&str, String> {
    let fine = !id.is_empty() && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    fine.then_some(id).ok_or_else(|| "Mail.tm sent an item this extension cannot open".into())
}

pub async fn store(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, STORE)
        .await
        .map_err(|_| "The saved mailbox could not be read. Run Reset, or delete the extension's data, to start over.".into())
}

pub async fn change<F>(ctx: &ExtensionContext, edit: F) -> Result<Value, String>
where
    F: FnOnce(&mut Value) + Send + 'static,
{
    sdk::update_store(ctx, STORE, move |value| {
        edit(value);
        Ok(())
    })
    .await
    .map_err(|_| "The mailbox could not be saved on this computer".into())
}

/// Forgets the mailbox and removes the message copies made for it. With `all`, settings too.
pub async fn forget(ctx: &ExtensionContext, all: bool) -> Result<(), String> {
    change(ctx, move |value| {
        if all {
            *value = json!({});
        } else {
            value["account"] = Value::Null;
        }
    })
    .await?;
    clear_copies(ctx).await;
    Ok(())
}

fn copies(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("messages")
}

async fn clear_copies(ctx: &ExtensionContext) {
    let _ = tokio::fs::remove_dir_all(copies(ctx)).await;
}

async fn write_copy(ctx: &ExtensionContext, name: String, bytes: Vec<u8>) -> Result<String, String> {
    let folder = copies(ctx);
    let path = folder.join(name);
    let write = async {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(&path, bytes).await
    };
    write.await.map_err(|_| "The message copy could not be saved")?;
    Ok(path.to_string_lossy().into_owned())
}

pub async fn domains() -> Result<Vec<String>, String> {
    let reply = Request::get(format!("{API}/domains")).json().await?;
    let names: Vec<String> = members(&reply)
        .iter()
        .filter(|d| d["isActive"] != false && d["isPrivate"] != true)
        .map(|d| ui::text(d, "domain").to_owned())
        .filter(|d| d.contains('.') && d.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)))
        .take(50)
        .collect();
    if names.is_empty() {
        return Err("Mail.tm is not offering any address right now, so no mailbox can be created. Try again later.".into());
    }
    Ok(names)
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "This computer could not provide random data")?;
    Ok(bytes)
}

fn pick(set: &[u8], byte: u8) -> char {
    char::from(set[usize::from(byte) % set.len()])
}

/// `N` characters from 32 symbols: 5 unbiased bits each.
pub fn random_word<const N: usize>() -> Result<String, String> {
    Ok(random::<N>()?.iter().map(|b| pick(b"abcdefghijkmnpqrstuvwxyz23456789", *b)).collect())
}

/// Something that can be read out loud, such as `bado-mirek-482`.
pub fn readable_name() -> Result<String, String> {
    let bytes = random::<12>()?;
    let mut name = String::new();
    for (index, pair) in bytes[..8].chunks(2).enumerate() {
        if index == 2 {
            name.push('-');
        }
        name.push(pick(b"bdfgklmnprstvz", pair[0]));
        name.push(pick(b"aeiou", pair[1]));
    }
    let number = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) % 900 + 100;
    Ok(format!("{name}-{number}"))
}

/// Creates `address` and makes it the current mailbox. `Ok(None)`: the address was refused.
/// The previous mailbox is deleted only once the new one is saved.
pub async fn create(ctx: &ExtensionContext, address: String) -> Result<Option<String>, String> {
    let old = store(ctx).await?["account"].clone();
    let password = random_word::<20>()?;
    let reply = Request::post(format!("{API}/accounts"), json!({"address": address, "password": password})).send().await?;
    if reply.status == 422 {
        return Ok(None);
    }
    let created = reply.success()?.json()?;
    let id = checked_id(ui::text(&created, "id"))?.to_owned();
    let account = json!({"address": address, "password": password, "id": id, "token": ""});
    change(ctx, move |value| value["account"] = account).await?;
    clear_copies(ctx).await;
    // A leftover mailbox is harmless and unreachable, so its removal cannot fail the new one.
    let _ = delete_remote(&old).await;
    Ok(Some(address))
}

async fn login(account: &Value) -> Result<String, Fail> {
    let body = json!({"address": account["address"], "password": account["password"]});
    let reply = Request::post(format!("{API}/token"), body).send().await?;
    if reply.status == 401 {
        return Err(Fail::Gone);
    }
    let token = ui::text(&reply.success()?.json()?, "token").to_owned();
    if token.is_empty() {
        return Err("Mail.tm did not open the mailbox. Try again later.".to_owned().into());
    }
    Ok(token)
}

async fn delete_remote(account: &Value) -> Result<(), String> {
    let Ok(id) = checked_id(ui::text(account, "id")) else {
        return Ok(());
    };
    let token = match login(account).await {
        Ok(token) => token,
        Err(Fail::Gone) => return Ok(()),
        Err(Fail::Other(reason)) => return Err(reason),
    };
    let reply = Request::new(Method::DELETE, format!("{API}/accounts/{id}")).bearer(&token).send().await?;
    if matches!(reply.status, 401 | 404) {
        return Ok(());
    }
    reply.success().map(|_| ())
}

/// Deletes the current mailbox on Mail.tm, then forgets it here.
pub async fn delete_account(ctx: &ExtensionContext) -> Result<(), String> {
    delete_remote(&store(ctx).await?["account"]).await?;
    forget(ctx, false).await
}

/// One authorised call. An expired token is renewed once with the saved password.
async fn call(ctx: &ExtensionContext, method: Method, path: &str, patch: Option<Value>, limit: usize) -> Result<Reply, Fail> {
    let account = store(ctx).await?["account"].clone();
    if !account.is_object() {
        return Err(Fail::Gone);
    }
    let mut token = ui::text(&account, "token").to_owned();
    for attempt in 0..2 {
        if token.is_empty() {
            token = login(&account).await?;
            let (fresh, id) = (token.clone(), account["id"].clone());
            change(ctx, move |value| {
                if value["account"]["id"] == id {
                    value["account"]["token"] = json!(fresh);
                }
            })
            .await?;
        }
        let mut request = Request::new(method.clone(), format!("{API}{path}")).bearer(&token).limit(limit);
        if limit > JSON_LIMIT {
            request = request.timeout(120);
        }
        if let Some(patch) = &patch {
            request = request.body(Body::Bytes(patch.to_string().into_bytes(), "application/merge-patch+json".into()));
        }
        let reply = request.send().await?;
        if reply.status != 401 {
            return Ok(reply.success()?);
        }
        if attempt == 0 {
            token.clear();
        }
    }
    Err(Fail::Gone)
}

/// The newest messages, at most 100.
pub async fn messages(ctx: &ExtensionContext) -> Result<Vec<Value>, Fail> {
    let mut all: Vec<Value> = vec![];
    for page in 1..=4 {
        let reply = call(ctx, Method::GET, &format!("/messages?page={page}"), None, JSON_LIMIT).await?.json()?;
        if !reply.is_array() && !reply["hydra:member"].is_array() {
            return Err("Mail.tm answered in a format this extension does not know".to_owned().into());
        }
        let rows = members(&reply);
        all.extend(rows.iter().filter(|m| checked_id(ui::text(m, "id")).is_ok()).cloned());
        let total = reply["hydra:totalItems"].as_u64().unwrap_or(0) as usize;
        if rows.is_empty() || page as usize * 30 >= total || all.len() >= MAX_MESSAGES {
            break;
        }
    }
    all.truncate(MAX_MESSAGES);
    Ok(all)
}

pub async fn message(ctx: &ExtensionContext, id: &str) -> Result<Value, Fail> {
    let path = format!("/messages/{}", checked_id(id)?);
    let message = call(ctx, Method::GET, &path, None, 16 * 1024 * 1024).await?.json()?;
    if ui::text(&message, "id") != id {
        return Err("Mail.tm answered in a format this extension does not know".to_owned().into());
    }
    Ok(message)
}

pub async fn mark_read(ctx: &ExtensionContext, id: &str) {
    if let Ok(id) = checked_id(id) {
        // Only the unread mark depends on this, so a failure is not worth a message.
        let _ = call(ctx, Method::PATCH, &format!("/messages/{id}"), Some(json!({"seen": true})), JSON_LIMIT).await;
    }
}

pub async fn delete_message(ctx: &ExtensionContext, id: &str) -> Result<(), Fail> {
    let id = checked_id(id)?;
    call(ctx, Method::DELETE, &format!("/messages/{id}"), None, JSON_LIMIT).await?;
    for extension in ["html", "eml"] {
        let _ = tokio::fs::remove_file(copies(ctx).join(format!("{id}.{extension}"))).await;
    }
    Ok(())
}

async fn eml(ctx: &ExtensionContext, id: &str) -> Result<Vec<u8>, Fail> {
    let path = format!("/messages/{}/download", checked_id(id)?);
    Ok(call(ctx, Method::GET, &path, None, MAX_FILE).await?.body)
}

/// Hands the original message to the user's mail program.
pub async fn open_in_mail_app(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let bytes = eml(ctx, id).await.map_err(Fail::text)?;
    let path = write_copy(ctx, format!("{}.eml", checked_id(id)?), bytes).await?;
    sdk::open(ctx, &path).await.map(|_| ())
}

pub async fn save_eml(ctx: &ExtensionContext, id: &str) -> Result<String, String> {
    let folder = files::downloads()?;
    let bytes = eml(ctx, id).await.map_err(Fail::text)?;
    save(ctx, folder, format!("message-{}.eml", checked_id(id)?), bytes).await
}

pub async fn save_attachment(ctx: &ExtensionContext, id: &str, attachment: &str, name: &str) -> Result<String, String> {
    let folder = files::downloads()?;
    let path = format!("/messages/{}/attachment/{}", checked_id(id)?, checked_id(attachment)?);
    let reply = call(ctx, Method::GET, &path, None, MAX_FILE).await.map_err(Fail::text)?;
    save(ctx, folder, files::safe_name(name, "attachment"), reply.body).await
}

async fn save(ctx: &ExtensionContext, folder: PathBuf, name: String, bytes: Vec<u8>) -> Result<String, String> {
    let path = files::save_new(folder, name, bytes).await?;
    files::reveal(ctx, &path).await?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(format!("Saved {name} to Downloads"))
}

pub fn body(message: &Value) -> html_text::Text {
    let html: String = list(&message["html"]).iter().filter_map(Value::as_str).collect();
    let text = html_text::from_html(&html);
    if text.plain.is_empty() {
        html_text::from_plain(ui::text(message, "text"))
    } else {
        text
    }
}

pub fn subject(message: &Value) -> String {
    match ui::clean_line(ui::text(message, "subject"), 300) {
        subject if subject.is_empty() => "No subject".into(),
        subject => subject,
    }
}

pub fn person(value: &Value) -> String {
    let (name, address) = (ui::clean_line(ui::text(value, "name"), 200), ui::clean_line(ui::text(value, "address"), 300));
    match (name.is_empty(), address.is_empty()) {
        (true, true) => "Unknown sender".into(),
        (true, false) => address,
        (false, true) => name,
        (false, false) => format!("{name} <{address}>"),
    }
}

pub fn when(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Local).format("%b %-d, %H:%M").to_string())
        .unwrap_or_else(|_| "Unknown time".into())
}

/// The message screen. `actions` are the ids of the actions it offers.
pub fn detail(message: &Value, back: String, actions: Vec<String>) -> Value {
    let text = body(message);
    let markdown = format!(
        "# {}\n\n{}",
        ui::escape_markdown(&subject(message)),
        if text.markdown.is_empty() { "This message has no text." } else { &text.markdown },
    );
    let mut rows = vec![label("From", &person(&message["from"]))];
    for (title, key) in [("To", "to"), ("Cc", "cc"), ("Bcc", "bcc")] {
        rows.extend(list(&message[key]).iter().take(20).map(|p| label(title, &person(p))));
    }
    rows.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
    rows.push(label("Received", &when(ui::text(message, "createdAt"))));
    if message["retentionDate"].is_string() {
        rows.push(label("Deleted by Mail.tm", &when(ui::text(message, "retentionDate"))));
    }
    for file in list(&message["attachments"]).iter().take(20) {
        let name = files::safe_name(ui::text(file, "filename"), "attachment");
        rows.push(label("Attachment", &format!("{name}, {}", attachment_size(file))));
    }
    let mut root = ui::node(
        "Detail",
        json!({"navigationTitle": subject(message), "markdown": markdown, "actionIds": actions, "backActionId": back}),
        vec![],
    );
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    root
}

/// Mail.tm gives attachment sizes in kilobytes.
fn attachment_size(file: &Value) -> String {
    files::size(file["size"].as_u64().unwrap_or(0).saturating_mul(1024))
}

fn label(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A page of plain text that cannot load or run anything.
fn text_page(message: &Value) -> String {
    let title = escape_html(&subject(message));
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" \
         content=\"default-src 'none'; style-src 'unsafe-inline'\"><title>{title}</title>\
         <style>body{{font:16px/1.5 system-ui;max-width:46rem;margin:2rem auto;padding:0 1rem}}\
         pre{{font:inherit;white-space:pre-wrap;overflow-wrap:anywhere}}</style></head>\
         <body><h1>{title}</h1><p>From {}<br>{}</p><pre>{}</pre></body></html>",
        escape_html(&person(&message["from"])),
        escape_html(&when(ui::text(message, "createdAt"))),
        escape_html(&body(message).plain),
    )
}

pub async fn open_in_browser(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let message = message(ctx, id).await.map_err(Fail::text)?;
    let path = write_copy(ctx, format!("{}.html", checked_id(id)?), text_page(&message).into_bytes()).await?;
    sdk::open(ctx, &path).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_cannot_change_the_address() {
        assert!(checked_id("66f0a1b2c3").is_ok() && checked_id("ATTACH000001").is_ok());
        for bad in ["", "../accounts/1", "a b", "a?x", "é"] {
            assert!(checked_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn generated_names_and_passwords_vary() {
        let (a, b) = (readable_name().unwrap(), readable_name().unwrap());
        assert_ne!(a, b);
        assert!(a.len() == 13 && a.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'), "{a}");
        assert_eq!(random_word::<20>().unwrap().len(), 20);
        assert_ne!(random_word::<20>().unwrap(), random_word::<20>().unwrap());
    }

    #[test]
    fn the_browser_copy_holds_no_markup_from_the_message() {
        let page = text_page(&json!({
            "subject": "<img src=x>", "from": {"name": "\"A\"", "address": "a@b.c"},
            "html": ["<p>Hi</p><script>x()</script><img src='https://t.example/1.png' alt='<b>'>&lt;script&gt;"],
        }));
        assert!(page.contains("&lt;script&gt;") && !page.contains("<script"), "{page}");
        assert!(!page.contains("<img") && !page.contains("t.example"), "{page}");
    }

    #[test]
    fn incomplete_messages_have_a_screen() {
        let view = detail(&json!({"attachments": [{}], "to": [{}], "html": []}), "b".into(), vec![]);
        assert!(ui::text(&view["props"], "markdown").contains("has no text"));
        assert_eq!(body(&json!({"html": ["<img src=x>"], "text": "Code 1"})).plain, "Code 1");
    }
}
