//! 0x0: uploads to 0x0.st or a server like it, and the history that can delete them again.
//!
//! The server names a management token once, in the answer to the upload. It is the only way to
//! delete a file, so it is kept in this extension's private store and never shown.
use crate::{files, kit};
use chrono::Utc;
use kit::{array, change_stored, confirm, copy, danger, note, refresh, stored, tag, text, After, App, Fault, View};
use reqwest::multipart::Form;
use serde_json::{json, Value};
use std::time::Instant;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "uploads";
const DEFAULT: &str = "https://0x0.st";

struct Host {
    instance: Result<String, Fault>,
}

/// The server from the settings without a trailing slash. `http` is fine for one's own server.
fn instance(payload: &Value) -> Result<String, Fault> {
    let raw = text(&payload["preferences"], "instanceUrl").trim().trim_end_matches('/');
    let raw = if raw.is_empty() { DEFAULT } else { raw };
    let wrong = "The Instance URL is not a web address. Correct it in the extension settings.";
    let link = web::safe_link(raw).ok_or_else(|| Fault::setup(wrong))?;
    Ok(link.trim_end_matches('/').to_owned())
}

fn post(url: &str, form: Form) -> web::Request {
    let mut request = web::Request::new(reqwest::Method::POST, url).body(web::Body::Multipart(form));
    request.allow_http = url.starts_with("http://");
    request
}

/// Epoch seconds or milliseconds, whichever the server sends, as milliseconds.
fn expiry(header: Option<&str>) -> Option<i64> {
    let value: i64 = header?.trim().parse().ok().filter(|v| *v > 0)?;
    Some(if value < 100_000_000_000 { value * 1000 } else { value })
}

fn refusal(reply: web::Reply) -> String {
    match reply.status {
        413 => "The server says the file is too large".into(),
        415 => "The server does not accept this type of file".into(),
        _ => reply.success().err().unwrap_or_default(),
    }
}

async fn send(instance: &str, file: &files::Picked, seconds: u64) -> Result<Value, String> {
    let form = Form::new().part("file", files::part(file).await?);
    let reply = post(instance, form).timeout(seconds).send().await?;
    if !reply.ok() {
        return Err(refusal(reply));
    }
    let url = web::safe_link(reply.text().trim()).ok_or("The server did not answer with a link")?;
    let token = reply.header("x-token").map(str::trim).filter(|t| !t.is_empty());
    Ok(json!({
        "url": url, "fileName": file.name, "token": token, "uploadedAt": Utc::now().timestamp_millis(),
        "expiresAt": expiry(reply.header("x-expires")), "instanceUrl": instance,
    }))
}

fn alive(row: &Value, now: i64) -> bool {
    row["expiresAt"].as_i64().is_none_or(|end| end > now)
}

async fn forget(ctx: &ExtensionContext, url: String) -> Result<(), String> {
    change_stored(ctx, STORE, move |rows| rows.retain(|row| row["url"] != url)).await
}

/// Asks the server to delete a file. One that is already gone counts as deleted.
async fn delete_remote(url: &str, token: &str) -> Result<(), String> {
    let form = Form::new().text("token", token.to_owned()).text("delete", "");
    let reply = post(url, form).send().await?;
    match reply.status {
        200..=299 | 404 | 410 | 451 => Ok(()),
        401 | 403 => Err("The server did not accept the management token of this file".into()),
        _ => Err(refusal(reply)),
    }
}

async fn upload(ctx: &ExtensionContext, instance: &str, chosen: &Value) -> Result<After, Fault> {
    // Tezbar ends an action after 300 seconds, the question included.
    let started = Instant::now();
    let picked = files::inspect(chosen).await?;
    let [file] = picked.as_slice() else { return Err("Choose one file at a time".into()) };
    let detail = format!("{} will be sent to {instance}. Anyone with the link can open it.", files::summary(&picked));
    if !confirm(ctx, "Upload this file?", &detail, "Upload").await? {
        return Ok(After::Redraw);
    }
    let mut record = send(instance, file, 290u64.saturating_sub(started.elapsed().as_secs()).max(1)).await?;
    let entry = record.clone();
    let saved = change_stored(ctx, STORE, move |rows| {
        let now = Utc::now().timestamp_millis();
        rows.retain(|row| row["url"] != entry["url"] && alive(row, now));
        rows.insert(0, entry);
    });
    let saved = saved.await;
    let copied = ui::copy_text(ctx, text(&record, "url"), "").await.is_ok();
    record["token"].take();
    record["kind"] = json!("done");
    let said = match (saved, copied) {
        (Err(reason), _) => format!("Uploaded, but it cannot be deleted later. {reason}."),
        (_, true) => "Uploaded. The link is on your clipboard.".into(),
        (_, false) => "Uploaded, but the link could not be copied".into(),
    };
    Ok(After::Swap(record, said))
}

async fn delete(ctx: &ExtensionContext, url: String) -> Result<After, Fault> {
    let rows = stored(ctx, STORE).await?;
    let row = rows.iter().find(|row| row["url"] == url).ok_or("That file is no longer in the history")?;
    let (name, token) = (text(row, "fileName"), row["token"].as_str());
    let detail = match token {
        Some(_) => format!("{name} disappears from {} for everyone. This cannot be undone.", text(row, "instanceUrl")),
        None => format!("There is no management token for {name}, so it stays on the server and only leaves this list."),
    };
    if !confirm(ctx, "Delete this file?", &detail, "Delete").await? {
        return Ok(After::Redraw);
    }
    if let Some(token) = token {
        delete_remote(&url, token).await.map_err(|reason| format!("The file was not deleted. {reason}"))?;
    }
    let said = if token.is_some() { "File deleted" } else { "Removed from the history" };
    forget(ctx, url).await?;
    Ok(After::Changed(said.into()))
}

impl App for Host {
    fn home(&self, command: &str) -> Value {
        if command == "history" { json!({"kind": "history", "local": true}) } else { json!({"kind": "form"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "form" => self.instance.clone().map(|_| ()),
            "history" => {
                let now = Utc::now().timestamp_millis();
                let mut rows = stored(ctx, STORE).await?;
                rows.retain(|row| alive(row, now));
                for row in &mut rows {
                    row["deletable"] = json!(row["token"].take().is_string());
                }
                screen["rows"] = json!(rows);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "history" => draw_history(screen, view),
            "done" => {
                let url = text(screen, "url");
                let actions = vec![
                    view.action("Open in Browser", "open", url),
                    copy(view, "Copy Link", url, "Link copied"),
                    view.action("Upload Another File", "again", Value::Null),
                ];
                let ends = screen["expiresAt"].as_i64().map(|end| format!("\n\nThe server keeps it until {}.", kit::millis(end)));
                let name = ui::escape_markdown(text(screen, "fileName"));
                let markdown = format!("# Uploaded\n\n{name}\n\n{url}{}\n\nUpload History can delete it.", ends.unwrap_or_default());
                ("Uploaded".into(), kit::page(&markdown, actions))
            }
            _ => {
                let actions = vec![view.submit("Upload", "upload", Value::Null)];
                let picker = json!({"allowMultipleSelection": false, "canChooseDirectories": false, "required": true});
                let host = self.instance.as_deref().unwrap_or(DEFAULT);
                let fields = vec![kit::field("FilePicker", "file", "File", picker), kit::describe("Server", host)];
                ("Upload File".into(), kit::form("Upload File", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        let url = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            "upload" => upload(ctx, &self.instance.clone()?, &payload["formValues"]["file"]).await,
            "delete" => delete(ctx, url).await,
            "remove" => {
                forget(ctx, url).await?;
                Ok(After::Changed("Removed from the history".into()))
            }
            "clear" => {
                let detail = "The files stay on the server, and without the history you can no longer delete them there.";
                if !confirm(ctx, "Clear the upload history?", detail, "Clear").await? {
                    return Ok(After::Redraw);
                }
                change_stored(ctx, STORE, Vec::clear).await?;
                Ok(After::Changed("History cleared".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn draw_history(screen: &Value, view: &mut View) -> (String, Value) {
    let all: Vec<&Value> = array(&screen["rows"]).iter().collect();
    let none = all.is_empty();
    let (rows, more) = kit::matching(screen, all, |row| format!("{} {}", text(row, "fileName"), text(row, "url")));
    let again = refresh(view);
    let clear = danger(view, "Clear History", "clear", Value::Null);
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let url = text(row, "url");
            let actions = vec![
                view.action("Open in Browser", "open", url),
                copy(view, "Copy Link", url, "Link copied"),
                danger(view, "Delete File", "delete", url),
                view.action("Remove from History", "remove", url),
                again.clone(),
                clear.clone(),
            ];
            let ends = row["expiresAt"].as_i64().map(|end| format!("until {}", kit::millis(end)));
            let accessories = vec![
                tag(if row["deletable"] == true { "" } else { "cannot be deleted" }, "yellow"),
                note(ends.unwrap_or_default()),
                note(kit::millis(row["uploadedAt"].as_i64().unwrap_or_default())),
            ];
            kit::row(url, text(row, "fileName"), url, accessories, actions)
        })
        .collect();
    if children.is_empty() {
        let (title, body) = match none {
            true => ("No Uploads Yet", "Files uploaded with Upload File appear here."),
            false => ("Nothing Found", "No upload matches your search."),
        };
        children.push(ui::empty("List.EmptyView", title, body, &[again]));
    }
    ("Upload History".into(), kit::list(children, kit::searched("Search uploads", more)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Host { instance: instance(payload) }, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_comes_from_the_settings() {
        let with = |url: &str| instance(&json!({"preferences": {"instanceUrl": url}}));
        assert_eq!(with(""), Ok(DEFAULT.into()));
        assert_eq!(with(" http://localhost:8080// "), Ok("http://localhost:8080".into()));
        for bad in ["nope", "ftp://x.example", "https://u:p@x.example"] {
            assert!(with(bad).is_err_and(|f| f.settings), "{bad}");
        }
    }

    #[test]
    fn expiry_is_read_in_both_units() {
        assert_eq!(expiry(Some("1800000000")), Some(1_800_000_000_000));
        assert_eq!(expiry(Some("1800000000000")), Some(1_800_000_000_000));
        for bad in [None, Some(""), Some("-5"), Some("soon"), Some("99999999999999999999")] {
            assert_eq!(expiry(bad), None);
        }
    }

    #[test]
    fn expired_files_leave_the_history() {
        assert!(alive(&json!({}), 10) && alive(&json!({"expiresAt": 11}), 10) && !alive(&json!({"expiresAt": 10}), 10));
    }
}
