//! Imgur: anonymous uploads and the history of them, which is the only place their delete
//! links exist.
use crate::files::{self, confirm, explain, notice, safe_name, size};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.imgur.com/3";
const STORE: &str = "uploads";
const PAGE: usize = 100;
const MAX_FILES: usize = 50;
const MB: u64 = 1024 * 1024;

/// What Imgur takes: the media type, and whether it goes in the `video` field.
fn kind(path: &Path) -> Option<(&'static str, bool)> {
    Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => ("image/jpeg", false),
        "png" => ("image/png", false),
        "gif" => ("image/gif", false),
        "apng" => ("image/apng", false),
        "tif" | "tiff" => ("image/tiff", false),
        "mp4" => ("video/mp4", true),
        "mpeg" | "mpg" => ("video/mpeg", true),
        "avi" => ("video/x-msvideo", true),
        "mkv" => ("video/x-matroska", true),
        "flv" => ("video/x-flv", true),
        "wmv" => ("video/x-ms-wmv", true),
        _ => return None,
    })
}

struct Media {
    path: PathBuf,
    name: String,
    mime: &'static str,
    video: bool,
    bytes: u64,
}

async fn inspect(paths: &[Value]) -> Result<Vec<Media>, String> {
    if paths.is_empty() {
        return Err("Choose at least one picture or video".into());
    }
    if paths.len() > MAX_FILES {
        return Err(format!("Choose at most {MAX_FILES} files at a time"));
    }
    let mut media = vec![];
    for path in paths.iter().filter_map(Value::as_str).map(PathBuf::from) {
        let name = safe_name(&path.to_string_lossy(), "file");
        let (mime, video) = kind(&path).ok_or_else(|| format!("Imgur does not accept {name}"))?;
        let bytes = match tokio::fs::metadata(&path).await {
            Ok(info) if info.is_file() && info.len() > 0 => info.len(),
            _ => return Err(format!("{name} could not be read or is empty")),
        };
        let limit = if video || mime == "image/gif" { 200 * MB } else { 20 * MB };
        if bytes > limit {
            return Err(format!("{name} is too large ({}). Imgur's limit is {}.", size(bytes), size(limit)));
        }
        media.push(Media { path, name, mime, video, bytes });
    }
    Ok(media)
}

fn client_id(payload: &Value) -> Result<String, String> {
    let id = ui::text(&payload["preferences"], "clientID").trim();
    let fine = !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    fine.then(|| id.to_owned()).ok_or_else(|| "Set a valid Imgur Client ID in the extension settings".into())
}

/// Sends a request with the client ID and returns the `data` part of the answer.
async fn call(id: &str, method: Method, path: &str, body: web::Body) -> Result<Value, String> {
    let reply = web::Request::new(method, format!("{API}{path}"))
        .header("Authorization", format!("Client-ID {id}"))
        .body(body)
        .timeout(240)
        .send()
        .await?;
    match reply.status {
        401 | 403 => return Err("Imgur refused the Client ID. Set your own in the extension settings.".into()),
        429 => return Err("Imgur's upload limit is reached. Try again later, or set your own Client ID.".into()),
        400 => {
            let data = reply.json().unwrap_or_default()["data"]["error"].take();
            let reason = ui::clean_line(data.as_str().unwrap_or_else(|| ui::text(&data, "message")), 200);
            return Err(if reason.is_empty() { "Imgur did not accept the request".into() } else { format!("Imgur says: {reason}") });
        }
        _ => {}
    }
    let mut reply = reply.success()?.json()?;
    if reply["success"] != true {
        return Err("Imgur did not accept the request".into());
    }
    Ok(reply["data"].take())
}

fn word<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    let text = ui::text(value, key);
    let fine = !text.is_empty() && text.len() <= 100 && text.bytes().all(|b| b.is_ascii_alphanumeric());
    fine.then_some(text).ok_or_else(|| "Imgur answered in a format this extension does not know".into())
}

fn imgur_link(raw: &str) -> Option<String> {
    let link = web::safe_link(raw)?;
    let host = url::Url::parse(&link).ok()?.host_str()?.to_owned();
    (host == "imgur.com" || host.ends_with(".imgur.com")).then_some(link)
}

async fn send(id: &str, media: &Media, album: &Value) -> Result<Value, String> {
    let file = tokio::fs::File::open(&media.path).await.map_err(|_| format!("{} could not be read", media.name))?;
    let part = reqwest::multipart::Part::stream_with_length(file, media.bytes)
        .file_name(media.name.clone())
        .mime_str(media.mime)
        .map_err(|_| "The file type is not supported")?;
    let mut form = reqwest::multipart::Form::new()
        .text("type", "file")
        .part(if media.video { "video" } else { "image" }, part);
    if let Some(album) = album["deletehash"].as_str() {
        form = form.text("album", album.to_owned());
    }
    let data = call(id, Method::POST, "/upload", web::Body::Multipart(form)).await?;
    Ok(json!({
        "id": word(&data, "id")?,
        "deletehash": word(&data, "deletehash")?,
        "link": imgur_link(ui::text(&data, "link")).ok_or("Imgur did not return a link")?,
        "title": media.name,
        "type": media.mime,
        "size": data["size"].as_u64().unwrap_or(media.bytes),
        "width": data["width"].as_u64().unwrap_or(0),
        "height": data["height"].as_u64().unwrap_or(0),
        "datetime": data["datetime"].as_i64().unwrap_or_else(|| Local::now().timestamp()),
        "album": album,
    }))
}

async fn history(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The upload history could not be read")?;
    Ok(store["history"].as_array().cloned().unwrap_or_default())
}

/// Saved after every single file: losing a record would lose the only way to delete it.
async fn remember(ctx: &ExtensionContext, record: Value) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let mut rows = vec![record];
        rows.extend(store["history"].as_array().cloned().unwrap_or_default());
        store["history"] = json!(rows);
        Ok(())
    })
    .await
    .map(|_| ())
    .map_err(|_| "The file was uploaded, but it could not be added to the history".into())
}

fn screen(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

fn setup(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "form", Value::Null)];
    let markdown = format!("# Imgur needs a Client ID\n\n{}\n\nYou can register one at https://api.imgur.com/oauth2/addclient.", ui::escape_markdown(reason));
    screen(view, state, "Imgur", ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

async fn form(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> Value {
    if let Err(reason) = client_id(payload) {
        return setup(state, &reason);
    }
    // Having nothing selected is normal, so a failed look is the same as an empty one.
    let picked = ctx.host("host.selection.read", json!({"kind": "files"})).await.unwrap_or_default();
    let picked: Vec<&str> = picked
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|p| kind(Path::new(p)).is_some())
        .take(MAX_FILES)
        .collect();
    let mut view = ui::View::default();
    let actions = [view.submit("Upload", "upload", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let root = ui::node(
        "Form",
        json!({"navigationTitle": "Upload to Imgur", "actionIds": actions}),
        vec![
            ui::node("Form.TextField", json!({"id": "albumName", "title": "Album Title", "placeholder": "Optional",
                "info": "One file without a title is uploaded on its own. Several files always share an album."}), vec![]),
            ui::node("Form.FilePicker", json!({"id": "media", "title": "Media", "info": "Pictures and videos",
                "allowMultipleSelection": true, "canChooseDirectories": false, "defaultValue": picked}), vec![]),
        ],
    );
    screen(view, state, "Imgur", root)
}

async fn upload(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    let id = client_id(payload)?;
    let fields = &payload["formValues"];
    let media = inspect(fields["media"].as_array().map(Vec::as_slice).unwrap_or_default()).await?;
    let title = ui::clean_line(ui::text(fields, "albumName"), 200);
    let names = media.iter().take(5).map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
    let more = if media.len() > 5 { format!(" and {} more", media.len() - 5) } else { String::new() };
    let question = if media.len() == 1 { "Upload this file to Imgur?".to_owned() } else { format!("Upload {} files to Imgur?", media.len()) };
    let detail = format!(
        "{names}{more} ({}) will leave your computer. Anyone with the link can see an upload. The delete link is kept in View Images.",
        size(media.iter().map(|m| m.bytes).sum()),
    );
    if !confirm(ctx, &question, &detail, "Upload").await? {
        return Ok(notice(sdk::unchanged(), "Nothing was uploaded", true));
    }
    let mut album = Value::Null;
    if media.len() > 1 || !title.is_empty() {
        let fields = vec![("title".to_owned(), title.clone()), ("description".to_owned(), "Uploaded from Tezbar".to_owned())];
        let data = call(&id, Method::POST, "/album", web::Body::Form(fields))
            .await
            .map_err(|reason| format!("The album was not created and nothing was uploaded. {reason}"))?;
        let key = word(&data, "id")?;
        album = json!({"id": key, "title": title, "deletehash": word(&data, "deletehash")?, "link": format!("https://imgur.com/a/{key}")});
    }
    let (mut done, mut failure) = (vec![], None);
    for item in &media {
        match send(&id, item, &album).await {
            Ok(record) => {
                let saved = remember(ctx, record.clone()).await;
                done.push(record);
                if let Err(reason) = saved {
                    failure = Some(reason);
                    break;
                }
            }
            Err(reason) => {
                failure = Some(reason);
                break;
            }
        }
    }
    let Some(first) = done.first() else {
        return Err(failure.unwrap_or_else(|| "Nothing was uploaded".into()));
    };
    let link = ui::text(if album.is_null() { first } else { &album }, "link").to_owned();
    let copied = ui::copy_text(ctx, &link, "").await.is_ok();
    Ok(uploaded(state, &done, media.len(), &link, copied, failure.as_deref()))
}

fn uploaded(state: &mut Value, done: &[Value], wanted: usize, link: &str, copied: bool, failure: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open in Browser", "open", link), view.action("Copy Link", "copy", link)];
    if let [only] = done {
        actions.push(view.action("Copy Delete Link", "copy-delete", ui::text(only, "id")));
    }
    actions.push(view.action("Upload More", "form", Value::Null));
    let mut markdown = match failure {
        None => "# Uploaded\n\n".to_owned(),
        Some(reason) => format!("# {} of {wanted} files uploaded\n\n{}\n\n", done.len(), ui::escape_markdown(reason)),
    };
    markdown.push_str(&format!("{link}\n\n"));
    if copied {
        markdown.push_str("The link is on your clipboard.\n\n");
    }
    for record in done {
        markdown.push_str(&format!("- {}\n", ui::escape_markdown(ui::text(record, "title"))));
    }
    markdown.push_str("\nView Images keeps every upload with its delete link.");
    let root = ui::node("Detail", json!({"navigationTitle": "Uploaded", "markdown": markdown, "actionIds": actions}), vec![]);
    screen(view, state, "Imgur", root)
}

fn title(record: &Value) -> String {
    match ui::clean_line(ui::text(record, "title"), 200) {
        title if title.is_empty() => "Untitled".into(),
        title => title,
    }
}

fn is_video(record: &Value) -> bool {
    ui::text(record, "type").starts_with("video/")
}

fn row_actions(view: &mut ui::View, record: &Value) -> Vec<String> {
    let id = ui::text(record, "id");
    let link = ui::text(record, "link");
    vec![
        view.action("Open in Browser", "open", link),
        view.action("Copy Link", "copy", link),
        view.action("Download", "download", id),
        view.action("Copy Delete Link", "copy-delete", id),
        view.action("Delete from Imgur", "delete", id),
    ]
}

async fn gallery(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let records = match history(ctx).await {
        Ok(records) => records,
        Err(reason) => {
            let mut view = ui::View::default();
            let retry = view.action("Refresh", "gallery", Value::Null);
            let empty = ui::empty("Grid.EmptyView", "Could not open the history", &reason, &[retry]);
            return screen(view, state, "Imgur", ui::node("Grid", json!({}), vec![empty]));
        }
    };
    let query = ui::text(state, "query").to_lowercase();
    let matching: Vec<&Value> = records
        .iter()
        .filter(|r| query.is_empty() || title(r).to_lowercase().contains(&query) || ui::text(&r["album"], "title").to_lowercase().contains(&query))
        .collect();
    let shown = (state["shown"].as_u64().unwrap_or(0) as usize).max(PAGE);
    let mut view = ui::View::default();
    let mut tiles: Vec<Value> = matching
        .iter()
        .take(shown)
        .map(|record| {
            let id = ui::text(record, "id");
            let content = if is_video(record) { json!("Video") } else { json!(format!("https://i.imgur.com/{id}m.jpg")) };
            let mut actions = vec![view.action("Details", "details", id)];
            actions.extend(row_actions(&mut view, record));
            let subtitle = ui::text(&record["album"], "title");
            ui::node("Grid.Item", json!({"id": id, "title": title(record), "subtitle": subtitle, "content": content, "actionIds": actions}), vec![])
        })
        .collect();
    if tiles.is_empty() {
        let (head, text) = if records.is_empty() {
            ("No uploads yet", "Files uploaded with the Upload command appear here.")
        } else {
            ("Nothing found", "No upload has that name.")
        };
        tiles.push(ui::empty("Grid.EmptyView", head, text, &[]));
    }
    let root = ui::node(
        "Grid",
        json!({"columns": 4, "searchBarPlaceholder": "Search uploads", "__hasServerSearch": true, "filtering": false,
               "pagination": {"hasMore": matching.len() > shown}}),
        tiles,
    );
    screen(view, state, "Imgur", root)
}

async fn find(ctx: &ExtensionContext, id: &str) -> Result<Value, String> {
    history(ctx).await?.into_iter().find(|r| ui::text(r, "id") == id).ok_or_else(|| "That upload is no longer in the history".into())
}

fn details(state: &mut Value, record: &Value) -> Value {
    let mut view = ui::View::default();
    let back = view.callback("gallery", Value::Null);
    let actions = row_actions(&mut view, record);
    let label = |name: &str, text: &str| ui::node("Detail.Metadata.Label", json!({"title": name, "text": text}), vec![]);
    let uploaded = DateTime::from_timestamp(record["datetime"].as_i64().unwrap_or(0), 0)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    let mut rows = vec![
        label("File", &title(record)),
        label("Type", ui::text(record, "type")),
        label("Size", &size(record["size"].as_u64().unwrap_or(0))),
        label("Dimensions", &format!("{} x {}", record["width"].as_u64().unwrap_or(0), record["height"].as_u64().unwrap_or(0))),
        label("Uploaded", &uploaded),
    ];
    if let Some(link) = imgur_link(ui::text(&record["album"], "link")) {
        let name = Some(ui::text(&record["album"], "title")).filter(|t| !t.is_empty()).unwrap_or("Untitled");
        rows.push(ui::node("Detail.Metadata.Link", json!({"title": "Album", "text": name, "target": link}), vec![]));
    }
    let markdown = if is_video(record) {
        "This is a video. Open it in the browser to watch it.".to_owned()
    } else {
        format!("![{}]({})", ui::escape_markdown(&title(record)), ui::text(record, "link"))
    };
    let mut root = ui::node("Detail", json!({"navigationTitle": title(record), "markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    screen(view, state, "Imgur", root)
}

async fn download(ctx: &ExtensionContext, record: &Value) -> CoreResult {
    let folder = files::downloads()?;
    let link = imgur_link(ui::text(record, "link")).ok_or("This upload has no usable link")?;
    let reply = web::Request::get(&link).limit(200 * MB as usize).timeout(240).send().await?;
    let is_media = reply.header("content-type").is_some_and(|t| t.starts_with("image/") || t.starts_with("video/"));
    // Imgur redirects to a placeholder when the file is gone.
    if (300..400).contains(&reply.status) || reply.status == 404 || (reply.ok() && !is_media) {
        return Err("Imgur no longer has this file".into());
    }
    let bytes = reply.success()?.body;
    let path = files::save_new(folder, safe_name(&title(record), "imgur"), bytes).await?;
    files::reveal(ctx, &path).await?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(notice(sdk::unchanged(), &format!("Saved {name} to Downloads"), true))
}

async fn delete(ctx: &ExtensionContext, state: &mut Value, payload: &Value, record: &Value) -> CoreResult {
    let id = client_id(payload)?;
    let key = word(record, "deletehash")?;
    let detail = format!("{} disappears for everyone who has the link. This cannot be undone.", title(record));
    if !confirm(ctx, "Delete this upload from Imgur?", &detail, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    call(&id, Method::DELETE, &format!("/image/{key}"), web::Body::Empty)
        .await
        .map_err(|reason| format!("The upload was not deleted. {reason}"))?;
    let gone = record["id"].clone();
    sdk::update_store(ctx, STORE, move |store| {
        if let Some(rows) = store["history"].as_array_mut() {
            rows.retain(|r| r["id"] != gone);
        }
        Ok(())
    })
    .await
    .map_err(|_| "The upload was deleted, but the history could not be updated")?;
    Ok(notice(gallery(ctx, state).await, "Deleted from Imgur", true))
}

async fn act(ctx: &ExtensionContext, command: &str, state: &mut Value, payload: &Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => ctx.host("host.settings.open", json!({"section": "settings-extensions"})).await.map(|_| sdk::unchanged()),
        "upload" => upload(ctx, state, payload).await,
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Link copied").await,
        "copy-delete" => {
            let record = find(ctx, text).await?;
            let link = format!("https://imgur.com/delete/{}", word(&record, "deletehash")?);
            ui::copy_text(ctx, &link, "Delete link copied. Keep it private.").await
        }
        "details" => Ok(details(state, &find(ctx, text).await?)),
        "download" => download(ctx, &find(ctx, text).await?).await,
        "delete" => {
            let record = find(ctx, text).await?;
            delete(ctx, state, payload, &record).await
        }
        _ if command == "view-images" => Ok(gallery(ctx, state).await),
        _ => Ok(form(ctx, state, payload).await),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let result = match (op, command) {
        ("extension:run-command", "index") => Ok(form(ctx, state, payload).await),
        ("extension:run-command", "view-images") => Ok(gallery(ctx, state).await),
        ("extension:search-text-changed", "view-images") => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200));
            state["shown"] = json!(PAGE);
            Ok(gallery(ctx, state).await)
        }
        ("extension:load-more", "view-images") => {
            state["shown"] = json!(state["shown"].as_u64().unwrap_or(PAGE as u64) + PAGE as u64);
            Ok(gallery(ctx, state).await)
        }
        ("extension:invoke-action", _) => act(ctx, command, state, payload).await,
        _ => Ok(sdk::unchanged()),
    };
    explain(op, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_types_match_what_imgur_takes() {
        assert_eq!(kind(Path::new("C:\\Фото\\кот.PNG")), Some(("image/png", false)));
        assert_eq!(kind(Path::new("a.mkv")), Some(("video/x-matroska", true)));
        assert!(kind(Path::new("a.exe")).is_none() && kind(Path::new("png")).is_none());
    }

    #[test]
    fn the_client_id_is_checked_before_use() {
        let with = |id: &str| client_id(&json!({"preferences": {"clientID": id}}));
        assert_eq!(with(" abc123 "), Ok("abc123".into()));
        for bad in ["", " ", "a b", "é", "a\r\nX: y"] {
            assert!(with(bad).is_err(), "{bad}");
        }
        assert!(client_id(&json!({})).is_err());
    }

    #[test]
    fn links_must_belong_to_imgur() {
        assert!(imgur_link("https://i.imgur.com/a.png").is_some());
        for bad in ["https://imgur.com.evil.example/a", "https://notimgur.com/a", "javascript:1", ""] {
            assert!(imgur_link(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_damaged_record_still_has_a_screen() {
        details(&mut json!({}), &json!({"title": "[x](y) 🙂", "datetime": i64::MAX}));
    }

    #[tokio::test]
    async fn bad_choices_are_explained() {
        assert!(inspect(&[]).await.is_err());
        assert!(inspect(&[json!("C:\\missing\\a.png")]).await.is_err_and(|e| e.contains("a.png")));
        assert!(inspect(&[json!("a.txt")]).await.is_err_and(|e| e.contains("does not accept")));
    }
}
