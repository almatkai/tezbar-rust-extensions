//! UploadThing: upload files from disk or the clipboard, and browse what is there.
mod clipboard;

use crate::kit::{self, array, copy, danger, note, refresh, tag, text, After, App, Fault, Page, Row, View};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.uploadthing.com";
const DASHBOARD: &str = "https://uploadthing.com/dashboard";
const PAGE: u64 = 20;
const STATES: [&str; 4] = ["Uploaded", "Uploading", "Deletion Pending", "Failed"];

/// The key inside a V7 token. The dashboard copies a whole `UPLOADTHING_TOKEN='...'` line, so
/// that form is accepted as well.
fn api_key(preferences: &Value) -> Result<String, Fault> {
    let help = |title: &str, message: &str| Fault::setup(title, message, Some(("Open Dashboard", DASHBOARD)));
    let mut raw = text(preferences, "token").trim();
    if let Some((_, value)) = raw.split_once("UPLOADTHING_TOKEN").and_then(|(_, rest)| rest.split_once('=')) {
        raw = value;
    }
    let raw = raw.trim().trim_matches(['"', '\'']);
    if raw.is_empty() {
        return Err(help("Connect UploadThing", "Copy the token from the API Keys page of your app (V7 tab) into the extension settings."));
    }
    let token: Option<Value> = STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let key = token.as_ref().map(|t| text(t, "apiKey").trim().to_owned()).unwrap_or_default();
    let fine = !key.is_empty() && key.chars().all(|c| c.is_ascii_graphic());
    if !fine {
        return Err(help("This Token Cannot Be Used", "The extension needs a V7 token from the API Keys page of your app. Older secret keys do not work."));
    }
    Ok(key)
}

fn checked(reply: web::Reply) -> Result<Value, Fault> {
    if matches!(reply.status, 401 | 403) {
        return Err(Fault::setup("UploadThing Refused the Token", "It may have been revoked. Copy a new V7 token into the extension settings.", Some(("Open Dashboard", DASHBOARD))));
    }
    let said = reply.json().map(|b| ui::clean_line(text(&b, "error"), 300)).unwrap_or_default();
    if !said.is_empty() {
        return Err(Fault::titled("UploadThing Reported a Problem", said));
    }
    Ok(reply.success()?.json()?)
}

fn request(key: &str, path: &str, body: &Value) -> web::Request {
    web::Request::post(format!("{API}{path}"), body.clone()).header("x-uploadthing-api-key", key).timeout(20)
}

/// A question, although UploadThing uses POST for everything.
async fn ask(key: &str, path: &str, body: Value) -> Result<Value, Fault> {
    checked(kit::read(|| request(key, path, &body)).await?)
}

async fn signed_url(key: &str, file: &str) -> Result<String, Fault> {
    let reply = ask(key, "/v6/requestFileAccess", json!({"fileKey": file})).await?;
    let url = if text(&reply, "ufsUrl").is_empty() { text(&reply, "url") } else { text(&reply, "ufsUrl") };
    web::safe_link(url).ok_or_else(|| "UploadThing sent no usable address".into())
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Registers one file and sends it once.
async fn upload(key: &str, path: &Path, access: &str) -> Result<Value, String> {
    let name = file_name(path);
    let size = match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return Err("this is a folder".into()),
        Err(_) => return Err("the file cannot be read".into()),
    };
    let kind = mime_guess::from_path(path).first_or_octet_stream();
    let mut body = json!({"fileName": name, "fileSize": size, "fileType": kind.essence_str(), "contentDisposition": "inline"});
    if !access.is_empty() {
        body["acl"] = json!(access);
    }
    let place = checked(kit::write(request(key, "/v7/prepareUpload", &body)).await?).map_err(|f| f.message)?;
    let (file, target) = (text(&place, "key").to_owned(), text(&place, "url").to_owned());
    if file.is_empty() || target.is_empty() {
        return Err("UploadThing did not say where to send it".into());
    }
    let part = reqwest::multipart::Part::file(path).await.map_err(|_| "the file cannot be read")?;
    let form = reqwest::multipart::Form::new().part("file", part);
    // The address is signed; it neither needs nor gets the API key.
    let send = web::Request::new(Method::PUT, target).body(web::Body::Multipart(form)).timeout(280);
    let done = checked(kit::write(send).await?).map_err(|f| f.message)?;
    let known = web::safe_link(if text(&done, "ufsUrl").is_empty() { text(&done, "url") } else { text(&done, "ufsUrl") });
    // The upload is complete here. Without a signed address the plain one still helps for public files.
    let url = signed_url(key, &file).await.ok().or(known);
    Ok(json!({"key": file, "name": name, "size": size, "url": url, "image": kind.type_() == "image"}))
}

fn access_name(access: &str) -> &'static str {
    match access {
        "private" => "Private",
        "public-read" => "Public",
        _ => "",
    }
}

fn state_color(state: &str) -> &'static str {
    match state {
        "Uploaded" => "green",
        "Failed" => "red",
        "Deletion Pending" => "orange",
        _ => "blue",
    }
}

struct UploadThing {
    key: Result<String, Fault>,
    command: String,
    copy_first: bool,
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let app = &screen["app"];
    let (usual, free) = (text(app, "defaultACL"), app["allowACLOverride"] == true);
    let label = |access: &str| match access_name(access) {
        "" => "Upload Files".to_owned(),
        name => format!("Upload Files ({name})"),
    };
    let mut actions = vec![view.submit(&label(usual), "upload", usual)];
    if free {
        let other = if usual == "private" { "public-read" } else { "private" };
        actions.push(view.submit(&label(other), "upload", other));
    }
    let mut fields = vec![];
    if !text(screen, "note").is_empty() {
        fields.push(kit::describe("Clipboard", text(screen, "note")));
        actions.push(view.action("Read Clipboard Again", "refresh", Value::Null));
    }
    fields.push(kit::field("FilePicker", "files", "Files", screen, screen["files"].clone(), json!({"allowMultipleSelection": true, "canChooseDirectories": false, "required": true})));
    Page::new(if screen["clipboard"] == true { "Upload From Clipboard" } else { "Upload Files" }, kit::form(fields, actions))
}

fn draw_uploaded(screen: &Value, view: &mut View) -> Page {
    let more = view.action("Show All Files", "push", json!({"name": "files", "filter": ""}));
    let items = array(&screen["rows"])
        .iter()
        .map(|f| {
            let url = text(f, "url");
            let mut actions = vec![];
            if !url.is_empty() {
                actions.push(view.action("Open in Browser", "open", url));
                actions.push(copy(view, "Copy URL", url, "URL copied"));
            }
            actions.push(more.clone());
            let content = if f["image"] == true && !url.is_empty() { json!(url) } else { json!("raycast-document") };
            let props = json!({
                "id": f["key"], "content": content, "title": f["name"],
                "subtitle": kit::size(f["size"].as_f64().unwrap_or(0.0)), "actionIds": actions,
            });
            ui::node("Grid.Item", props, vec![])
        })
        .collect();
    Page::new("Uploaded Files", ui::node("Grid", json!({}), items))
}

impl UploadThing {
    fn draw_files(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let filter = text(screen, "filter");
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .filter(|f| filter.is_empty() || f["status"] == filter)
            .map(|f| {
                let (key, state) = (text(f, "key"), text(f, "status"));
                let mut actions = vec![view.action("Open in Browser", "file-open", key), view.action("Copy URL", "file-copy", key)];
                if self.copy_first {
                    actions.reverse();
                }
                actions.push(danger(view, "Delete File", "file-delete", json!({"key": key, "name": f["name"]})));
                actions.push(again.clone());
                let at = f["uploadedAt"].as_i64().and_then(chrono::DateTime::from_timestamp_millis).map(|t| kit::stamp(&t.to_rfc3339())).unwrap_or_default();
                Row {
                    id: key,
                    title: text(f, "name"),
                    icon: kit::icon("document", state_color(state)),
                    accessories: vec![note(kit::size(f["size"].as_f64().unwrap_or(0.0))), note(at), tag(state, state_color(state))],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if children.is_empty() {
            let send = view.action("Upload Files", "push", json!({"name": "upload"}));
            let (title, about) = if filter.is_empty() { ("No Files", "Nothing has been uploaded to this app yet.") } else { ("No Such Files", "None of the loaded files has this status.") };
            children.push(ui::empty("List.EmptyView", title, about, &[send, again]));
        }
        let options: Vec<(&str, &str)> = std::iter::once(("", "All Files")).chain(STATES.map(|s| (s, s))).collect();
        let dropdown = kit::choice(view, "Status", "filter", filter, false, &options);
        let more = !screen["more"].is_null();
        Page::new("Files", kit::list(children, json!({"searchBarAccessory": dropdown, "pagination": {"hasMore": more}})))
    }

    async fn send_files(&self, ctx: &ExtensionContext, access: &str, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = self.key.clone()?;
        let paths: Vec<PathBuf> = array(&payload["formValues"]["files"]).iter().filter_map(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from).collect();
        if paths.is_empty() {
            return Err(kit::invalid(screen, payload, &[("files", "Choose at least one file".into())]));
        }
        kit::typed(screen, payload);
        let names: Vec<String> = paths.iter().map(|p| file_name(p)).collect();
        let mut message = names.iter().take(12).cloned().collect::<Vec<_>>().join("\n");
        if names.len() > 12 {
            message.push_str(&format!("\nand {} more", names.len() - 12));
        }
        if access == "public-read" {
            message.push_str("\n\nAnyone with the address can open them.");
        }
        let count = if names.len() == 1 { "1 file".to_owned() } else { format!("{} files", names.len()) };
        let how = access_name(access).to_lowercase();
        let title = format!("Upload {count} to UploadThing{}{how}?", if how.is_empty() { "" } else { " as " });
        if !kit::confirm(ctx, &title, &message, "Upload").await? {
            return Ok(After::Stay);
        }
        let access = access.to_owned();
        let results = kit::fan_out(paths, 3, |path| {
            let (key, access) = (key.clone(), access.clone());
            async move { upload(&key, &path, &access).await.map_err(|e| format!("{}: {e}", file_name(&path))) }
        })
        .await;
        let (mut rows, mut failed) = (vec![], vec![]);
        for result in results {
            match result {
                Ok(row) => rows.push(row),
                Err(error) => failed.push(error),
            }
        }
        if rows.is_empty() {
            return Err(Fault::titled("Upload Failed", failed.join(". ")));
        }
        Ok(After::Push(json!({"name": "uploaded", "rows": rows, "failed": failed})))
    }
}

impl App for UploadThing {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "list-files" => json!({"name": "files", "filter": ""}),
            "upload-from-clipboard" => json!({"name": "upload", "clipboard": true}),
            _ => json!({"name": "upload"}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let key = self.key.clone()?;
        match text(screen, "name") {
            "upload" => {
                screen["app"] = ask(&key, "/v7/getAppInfo", json!({})).await?;
                if screen["clipboard"] == true {
                    let mut found = clipboard::files().await?;
                    found.retain(|p| p.is_file());
                    let count = found.len();
                    screen["note"] = match count {
                        0 => json!("No copied files were found. Choose files below."),
                        1 => json!("1 copied file was found."),
                        _ => json!(format!("{count} copied files were found.")),
                    };
                    screen["files"] = found.iter().map(|p| json!(p.to_string_lossy())).collect();
                    screen["values"] = Value::Null;
                }
            }
            "files" => {
                let offset = if screen["appending"] == true { screen["more"].as_u64().unwrap_or(0) } else { 0 };
                let reply = ask(&key, "/v6/listFiles", json!({"limit": PAGE, "offset": offset})).await?;
                let rows = array(&reply["files"]).to_vec();
                screen["more"] = if reply["hasMore"] == true && !rows.is_empty() { json!(offset + PAGE) } else { Value::Null };
                kit::collect(screen, rows);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "files" => self.draw_files(screen, view),
            "uploaded" => draw_uploaded(screen, view),
            _ => draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = self.key.clone()?;
        match verb {
            "upload" => self.send_files(ctx, data.as_str().unwrap_or_default(), payload, screen).await,
            "file-open" => Ok(After::Reply(ui::open_url(ctx, &signed_url(&key, data.as_str().unwrap_or_default()).await?).await?)),
            "file-copy" => {
                let url = signed_url(&key, data.as_str().unwrap_or_default()).await?;
                Ok(After::Reply(ui::copy_text(ctx, &url, "URL copied").await?))
            }
            "file-delete" => {
                let name = text(&data, "name");
                if !kit::confirm(ctx, &format!("Delete {name}?"), "Its address stops working. This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let done = checked(kit::write(request(&key, "/v6/deleteFiles", &json!({"fileKeys": [data["key"]]}))).await?)?;
                if done["deletedCount"].as_u64().unwrap_or(0) == 0 {
                    return Err(Fault::titled("Not Deleted", "UploadThing deleted nothing. Refresh the list and try again."));
                }
                if let Some(rows) = screen["rows"].as_array_mut() {
                    rows.retain(|f| f["key"] != data["key"]);
                }
                // The next page moved up by one with the list.
                if let Some(more) = screen["more"].as_u64() {
                    screen["more"] = json!(more.saturating_sub(1));
                }
                Ok(After::Said("File Deleted".into(), name.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = UploadThing { key: api_key(preferences), command: command.into(), copy_first: preferences["defaultAction"] == "copy" };
    let reply = kit::serve(&app, ctx, op, payload, state).await?;
    // Some files of a batch can fail while others are already up; say so once.
    let stack = state["stack"].as_array_mut();
    if let Some(failed) = stack.and_then(|s| s.last_mut()).map(|s| s["failed"].take()).filter(|f| !array(f).is_empty()) {
        let lines: Vec<&str> = array(&failed).iter().filter_map(Value::as_str).collect();
        return Ok(kit::with_toast(reply, "Some Files Were Not Uploaded", &lines.join(". "), false));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unwrapped() {
        let token = STANDARD.encode(r#"{"apiKey":"sk_live_1","appId":"a","regions":["sea1"]}"#);
        for raw in [token.clone(), format!("UPLOADTHING_TOKEN='{token}'"), format!("UPLOADTHING_TOKEN = \"{token}\""), token.trim_end_matches('=').into()] {
            assert_eq!(api_key(&json!({"token": raw})).unwrap(), "sk_live_1", "{raw}");
        }
        for bad in ["", "sk_live_1", "UPLOADTHING_TOKEN=", "привет", &STANDARD.encode("{}")] {
            assert!(api_key(&json!({"token": bad})).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn every_screen_draws_without_data() {
        let app = UploadThing { key: Ok("k".into()), command: String::new(), copy_first: true };
        for name in ["files", "uploaded", "upload"] {
            app.draw(&json!({"name": name}), &mut View::default());
        }
    }
}
