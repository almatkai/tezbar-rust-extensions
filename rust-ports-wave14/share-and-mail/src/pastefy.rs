//! Pastefy: creates pastes, encrypted on this computer if wanted, and lists those of an account.
use crate::kit;
use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use base64::Engine;
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use kit::{array, confirm, copy, danger, refresh, tag, text, After, App, Fault, View};
use md5::{Digest, Md5};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://pastefy.app";
const CHOICES: &str = "choices";
const NO_KEY: &str = "Your pastes belong to an account. Add your Pastefy API key in the extension settings.";

struct Pastefy {
    key: Option<String>,
    remember: bool,
    after: String,
}

/// Encrypts the way the Pastefy website expects: AES-256-CBC with the key and the start value
/// derived from the password and a salt by repeated MD5, as OpenSSL does.
fn encrypt(plain: &str, password: &str, salt: [u8; 8]) -> String {
    let mut derived: Vec<u8> = vec![];
    while derived.len() < 48 {
        let last = derived.len().saturating_sub(16);
        let mut hash = Md5::new();
        hash.update(&derived[last..]);
        hash.update(password);
        hash.update(salt);
        derived.extend(hash.finalize());
    }
    let (mut key, mut iv) = ([0; 32], [0; 16]);
    key.copy_from_slice(&derived[..32]);
    iv.copy_from_slice(&derived[32..48]);
    let sealed = cbc::Encryptor::<aes::Aes256>::new(&key.into(), &iv.into()).encrypt_padded_vec_mut::<Pkcs7>(plain.as_bytes());
    let mut out = b"Salted__".to_vec();
    out.extend(salt);
    out.extend(sealed);
    base64::engine::general_purpose::STANDARD.encode(out)
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "No random numbers are available, so nothing was encrypted")?;
    Ok(bytes)
}

fn new_password() -> Result<String, String> {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    Ok(random::<26>()?.iter().map(|b| LETTERS[usize::from(b % 32)] as char).collect())
}

/// Reads the expiry field and returns it the way the service wants it, in UTC.
fn expiry(raw: &str, now: DateTime<Utc>) -> Result<Option<String>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    let formats = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"];
    let day = || NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().map(|d| d.and_time(NaiveTime::MIN));
    let local = || formats.iter().find_map(|f| NaiveDateTime::parse_from_str(raw, f).ok()).or_else(day);
    let time = match DateTime::parse_from_rfc3339(raw) {
        Ok(time) => Some(time.with_timezone(&Utc)),
        Err(_) => local().and_then(|t| Local.from_local_datetime(&t).earliest()).map(|t| t.with_timezone(&Utc)),
    };
    let time = time.ok_or("Write the expiry as 2030-12-31 or 2030-12-31 18:00")?;
    if time <= now {
        return Err("The expiry is in the past".into());
    }
    Ok(Some(time.format("%Y-%m-%d %H:%M:%S").to_string()))
}

/// The folders with their full path, as pairs for a dropdown.
fn folders(list: &Value, prefix: &str, depth: usize, found: &mut Vec<Value>) {
    for folder in array(list) {
        let (id, path) = (kit::id(&folder["id"]), ui::clean_line(&format!("{prefix}{}", text(folder, "name")), 200));
        if id.is_empty() || found.len() >= 500 {
            continue;
        }
        found.push(json!([id, path]));
        if depth < 20 {
            folders(&folder["children"], &format!("{path}/"), depth + 1, found);
        }
    }
}

/// The parts of a paste as (name, content). A Multi-Paste holds them as JSON.
fn parts(paste: &Value) -> Vec<(String, String)> {
    let (title, content) = (text(paste, "title"), text(paste, "content"));
    if paste["type"] == "MULTI_PASTE" {
        if let Ok(Value::Array(list)) = serde_json::from_str(content) {
            return list.iter().map(|p| (text(p, "name").to_owned(), text(p, "contents").to_owned())).collect();
        }
    }
    vec![(title.to_owned(), content.to_owned())]
}

fn preview(paste: &Value, budget: usize) -> String {
    if paste["encrypted"] == true {
        return "This paste is encrypted. Open its original link to read it.".into();
    }
    let parts = parts(paste);
    let each = budget / parts.len().max(1);
    let shown = parts.iter().take(20).map(|(name, content)| {
        let heading = if parts.len() > 1 { format!("### {}\n\n", ui::escape_markdown(&ui::clean_line(name, 200))) } else { String::new() };
        let body = if text(paste, "title").ends_with(".md") { ui::bounded(content, each) } else { kit::code(content, each) };
        heading + &body
    });
    shown.collect::<Vec<_>>().join("\n\n")
}

impl Pastefy {
    fn request(&self, method: Method, path: &str) -> web::Request {
        let request = web::Request::new(method, format!("{SITE}/api/v2{path}"));
        match &self.key {
            Some(key) => request.bearer(key),
            None => request,
        }
    }

    fn secret(&self) -> &str {
        self.key.as_deref().unwrap_or_default()
    }

    async fn load_form(&self, ctx: &ExtensionContext, screen: &mut Value) {
        let mut choices = sdk::read_store(ctx, CHOICES).await.unwrap_or_default();
        screen["encrypted"] = choices["encrypted"].take();
        screen["visibility"] = if self.remember { choices["visibility"].take() } else { Value::Null };
        if self.key.is_some() {
            // Without the folders a paste can still be created.
            let reply = kit::read(self.request(Method::GET, "/user/folders?hide_pastes=true").timeout(10), self.secret()).await;
            let mut found = vec![];
            folders(reply.as_ref().unwrap_or(&Value::Null), "", 0, &mut found);
            screen["member"] = json!(reply.is_ok());
            screen["folders"] = json!(found);
        }
    }

    async fn load_list(&self, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_none() {
            return Err(Fault::setup(NO_KEY));
        }
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let path = format!("/user/pastes?page={page}&search={}", sdk::encode_component(text(screen, "query")));
        let found = kit::rows(&mut kit::read(self.request(Method::GET, &path), self.secret()).await?)?;
        screen["page"] = json!(page);
        screen["more"] = json!(!found.is_empty());
        kit::collect(screen, found);
        Ok(())
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let (title, content) = (kit::typed(payload, "title"), text(values, "content"));
        if content.trim().is_empty() {
            return Err("Enter the content first".into());
        }
        let visibility = kit::typed(payload, "visibility").to_owned();
        let (who, end) = match visibility.as_str() {
            "PUBLIC" => ("Everyone can find and read it.", "public"),
            "PRIVATE" => ("Only your account can read it.", "private"),
            "UNLISTED" => ("Anyone with the link can read it.", "unlisted"),
            _ => return Err("Choose who can see the paste".into()),
        };
        let expires = expiry(kit::typed(payload, "expire_at"), Utc::now())?;
        let (typed, wanted) = (text(values, "password"), values["encrypted"] == true);
        let encrypted = wanted || !typed.is_empty();
        let password = match (encrypted, typed) {
            (false, _) => String::new(),
            (true, "") => new_password()?,
            (true, typed) => typed.to_owned(),
        };
        let lock = if encrypted { " Its title and text are encrypted on this computer first." } else { "" };
        if !confirm(ctx, &format!("Create this {end} paste?"), &format!("It is sent to pastefy.app. {who}{lock}"), "Create").await? {
            return Ok(After::Redraw);
        }
        let mut body = json!({"title": title, "content": content, "encrypted": encrypted, "visibility": visibility});
        if encrypted {
            body["title"] = json!(encrypt(title, &password, random()?));
            body["content"] = json!(encrypt(content, &password, random()?));
        }
        let folder = kit::typed(payload, "folder");
        if !folder.is_empty() {
            body["folder"] = json!(folder);
        }
        if let Some(expires) = expires {
            body["expire_at"] = json!(expires);
        }
        let made = kit::write(self.request(Method::POST, "/paste").body(web::Body::Json(body)), self.secret()).await?;
        let id = kit::id(&made["paste"]["id"]);
        if id.is_empty() {
            return Err("Pastefy did not return a link. The paste may exist; look before trying again.".into());
        }
        // A password the user chose stays out of the link.
        let key = if encrypted && typed.is_empty() { format!("#{password}") } else { String::new() };
        let page = page_url(&id);
        let link = format!("{page}{key}");
        // Remembering the choices is a convenience, so a full disk does not spoil the paste.
        let _ = sdk::update_store(ctx, CHOICES, move |store| {
            store["encrypted"] = json!(wanted);
            store["visibility"] = json!(visibility);
            Ok(())
        })
        .await;
        let said = self.finish(ctx, &link).await;
        Ok(After::Swap(json!({"kind": "done", "page": page, "link": link, "sealed": !key.is_empty()}), said.into()))
    }

    /// Copies and opens the new link as the settings say.
    async fn finish(&self, ctx: &ExtensionContext, link: &str) -> &'static str {
        let copied = !matches!(self.after.as_str(), "copyAndOpen" | "copyOnly") || ui::copy_text(ctx, link, "").await.is_ok();
        let opened = !matches!(self.after.as_str(), "copyAndOpen" | "openOnly") || ui::open_url(ctx, link).await.is_ok();
        match (copied, opened, self.after.as_str()) {
            (false, _, _) => "Paste created, but its link could not be copied",
            (_, false, _) => "Paste created, but the browser could not be opened",
            (_, _, "copyAndOpen" | "copyOnly") => "Paste created. The link is on your clipboard.",
            _ => "Paste created",
        }
    }
}

fn page_url(id: &str) -> String {
    format!("{SITE}/{}", sdk::encode_component(id))
}

impl App for Pastefy {
    fn home(&self, command: &str) -> Value {
        if command == "pastefy-list" { json!({"kind": "list", "server": true}) } else { json!({"kind": "form"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "list" => self.load_list(screen).await?,
            "form" => self.load_form(ctx, screen).await,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list" => draw_list(screen, view),
            "done" => {
                let actions = vec![
                    copy(view, "Copy Link", text(screen, "link"), "Link copied"),
                    view.action("Open in Browser", "open", text(screen, "link")),
                    view.action("Create Another Paste", "again", Value::Null),
                ];
                let sealed = "\n\nThe full link also holds the key that decrypts the paste. Copy Link includes it. Without it nobody can read the paste.";
                let markdown = format!("# Paste created\n\n{}{}", text(screen, "page"), if screen["sealed"] == true { sealed } else { "" });
                ("Paste Created".into(), kit::page(&markdown, actions))
            }
            _ => draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = data.as_str().unwrap_or_default();
        match verb {
            "create" => self.create(ctx, payload).await,
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            "copy-content" | "paste-content" => {
                let row = array(&screen["rows"]).iter().find(|row| kit::id(&row["id"]) == id);
                let content = text(row.ok_or("That paste is no longer in the list")?, "content");
                if verb == "copy-content" {
                    return Ok(After::Reply(ui::copy_text(ctx, content, "Content copied").await?));
                }
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": content})).await?;
                ui::checked(reply, "Tezbar could not paste the text")?;
                Ok(After::Reply(ui::hud("Pasted")))
            }
            "delete" => {
                if !confirm(ctx, "Delete this paste?", "It disappears from Pastefy for everyone. This cannot be undone.", "Delete").await? {
                    return Ok(After::Redraw);
                }
                let path = format!("/paste/{}", sdk::encode_component(id));
                kit::write(self.request(Method::DELETE, &path), self.secret()).await?;
                if let Some(rows) = screen["rows"].as_array_mut() {
                    rows.retain(|row| kit::id(&row["id"]) != id);
                }
                Ok(After::Said("Paste deleted".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn draw_form(screen: &Value, view: &mut View) -> (String, Value) {
    let member = screen["member"] == true;
    let mut visible = vec![json!(["UNLISTED", "Unlisted"]), json!(["PUBLIC", "Public"])];
    if member {
        visible.push(json!(["PRIVATE", "Private"]));
    }
    let remembered = screen["visibility"].as_str().filter(|v| visible.iter().any(|o| o[0] == *v)).unwrap_or("UNLISTED");
    let actions = vec![view.submit("Create Paste", "create", Value::Null)];
    let mut fields = vec![
        kit::field("TextField", "title", "Title", json!({"placeholder": "notes.txt, or .md for Markdown"})),
        kit::field("TextArea", "content", "Content", json!({"placeholder": "Text or code", "required": true})),
        kit::field("Dropdown", "visibility", "Visibility", json!({"defaultValue": remembered, "options": visible})),
        kit::field("Checkbox", "encrypted", "Encryption", json!({"label": "Encrypt on this computer", "defaultValue": screen["encrypted"] == true})),
        kit::field("PasswordField", "password", "Password", json!({"placeholder": "Optional. Without one the link holds the key."})),
        kit::field("DatePicker", "expire_at", "Expires", json!({"placeholder": "2030-12-31 18:00"})),
    ];
    if member {
        let mut options = vec![json!(["", "None"])];
        options.extend_from_slice(array(&screen["folders"]));
        fields.push(kit::field("Dropdown", "folder", "Folder", json!({"defaultValue": "", "options": options})));
    }
    ("Paste to Pastefy".into(), kit::form("Paste to Pastefy", fields, actions))
}

fn draw_list(screen: &Value, view: &mut View) -> (String, Value) {
    let again = refresh(view);
    let rows = array(&screen["rows"]);
    let budget = (900_000 / rows.len().max(1)).min(6000);
    let mut children: Vec<Value> = rows
        .iter()
        .map(|paste| {
            let id = kit::id(&paste["id"]);
            let (link, encrypted) = (page_url(&id), paste["encrypted"] == true);
            let actions = vec![
                view.action("Copy Content", "copy-content", id.clone()),
                view.action("Paste Content to App", "paste-content", id.clone()),
                copy(view, "Copy URL", &link, "URL copied"),
                view.action("Open in Browser", "open", link),
                danger(view, "Delete Paste", "delete", id.clone()),
                again.clone(),
            ];
            let multi = if paste["type"] == "MULTI_PASTE" { "Multi-Paste" } else { "" };
            let title = if encrypted { "Encrypted paste" } else { text(paste, "title") };
            let mut item = kit::row(&id, title, "", vec![tag(multi, "blue")], actions);
            let labels = [
                ("Created", text(paste, "created_at").to_owned()),
                ("Expires", text(paste, "expire_at").to_owned()),
                ("Visibility", text(paste, "visibility").to_lowercase()),
            ];
            kit::aside(&mut item, &preview(paste, budget), &labels);
            item
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Pastes Found", "Pastes created with your account appear here.", &[again]));
    }
    let mut props = kit::searched("Search your pastes", screen["more"] == true);
    props["isShowingDetail"] = json!(!rows.is_empty());
    ("Pastefy".into(), kit::list(children, props))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Pastefy {
        key: kit::key(payload, "apiKey", NO_KEY).ok(),
        remember: preferences["rememberVisibility"] == true,
        after: preferences["afterCreate"].as_str().unwrap_or("copyAndOpen").to_owned(),
    };
    kit::serve(&app, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encryption_matches_the_website() {
        // Computed with Node's crypto module from the same salt, password and text.
        assert_eq!(encrypt("Привет 🙂", "пароль", *b"12345678"), "U2FsdGVkX18xMjM0NTY3OFPIoBFeF4MvtHgNzkTiHoxpoUeHR3kh4WuefvSvEcry");
        assert_ne!(new_password(), new_password());
        assert_eq!(new_password().unwrap().len(), 26);
    }

    #[test]
    fn expiry_accepts_common_forms_and_refuses_the_past() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        assert_eq!(expiry("", now), Ok(None));
        assert_eq!(expiry("2030-01-02T03:04:05+02:00", now), Ok(Some("2030-01-02 01:04:05".into())));
        for good in ["2030-01-02", "2030-01-02 03:04", "2030-01-02T03:04", "2030-01-02 03:04:05"] {
            assert!(expiry(good, now).is_ok_and(|e| e.is_some()), "{good}");
        }
        for bad in ["завтра", "2030-13-01", "2020-01-01", "🙂"] {
            assert!(expiry(bad, now).is_err(), "{bad}");
        }
    }

    #[test]
    fn folders_show_their_path() {
        let mut found = vec![];
        let list = json!([{"id": "a", "name": "Работа", "children": [{"id": "b", "name": "2030"}, {"name": "no id"}]}]);
        folders(&list, "", 0, &mut found);
        assert_eq!(found, [json!(["a", "Работа"]), json!(["b", "Работа/2030"])]);
        folders(&json!({"error": "x"}), "", 0, &mut found);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn previews_survive_damaged_pastes() {
        let multi = json!({"type": "MULTI_PASTE", "content": r#"[{"name": "a.rs", "contents": "1"}, {"name": "b_c", "contents": "2"}]"#});
        assert_eq!(preview(&multi, 1000), "### a\\.rs\n\n```\n1\n```\n\n### b\\_c\n\n```\n2\n```");
        assert_eq!(preview(&json!({"type": "MULTI_PASTE", "content": "broken"}), 1000), "```\nbroken\n```");
        assert_eq!(preview(&json!({"title": "a.md", "content": "# Hi"}), 1000), "# Hi");
        assert!(preview(&json!({"encrypted": true, "content": "U2Fs"}), 1000).contains("encrypted"));
        assert_eq!(preview(&json!({"type": "MULTI_PASTE", "content": "[]"}), 10), "");
        preview(&json!({}), 0);
    }
}
