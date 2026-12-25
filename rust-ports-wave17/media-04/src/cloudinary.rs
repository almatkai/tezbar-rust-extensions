//! Finds files in a Cloudinary library and uploads pictures from the clipboard or an address.
//!
//! An upload puts the file on a public server, so each one is confirmed first and sent once.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Body, Reply, Request}};

const SERVICE: &str = "Cloudinary";
const KEYS: &str = "https://console.cloudinary.com/settings/api-keys";
/// The largest picture any usual plan of Cloudinary takes.
const MOST: usize = 40 * 1024 * 1024;
/// The app does not load larger pictures.
const VIEWABLE: i64 = 2 * 1024 * 1024;
const RATIOS: [&str; 7] = ["16:9", "4:3", "3:2", "1:1", "2:3", "3:4", "9:16"];

struct Library {
    command: String,
    payload: Value,
}

struct Account {
    cloud: String,
    sign_in: String,
}

impl Account {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let missing = |what: &str| Fault::setup("Settings Are Incomplete", format!("Enter {what} in the extension settings. Cloudinary shows it on the page for API keys.")).page("Open API Keys", KEYS);
        let cloud = Some(kit::preference(payload, "cloudinaryCloudName")).filter(|c| !c.is_empty() && c.len() <= 100 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)));
        let cloud = cloud.ok_or_else(|| missing("the name of your cloud"))?;
        let key = kit::key_from(payload, "cloudinaryApiKey").filter(|key| !key.contains(':')).ok_or_else(|| missing("your API key"))?;
        let secret = kit::key_from(payload, "cloudinaryApiSecret").ok_or_else(|| missing("your API secret"))?;
        Ok(Self { cloud, sign_in: kit::basic(&key, &secret) })
    }

    fn post(&self, path: &str) -> Request {
        Request::new(reqwest::Method::POST, format!("https://api.cloudinary.com/v1_1/{}/{path}", self.cloud)).header("Authorization", self.sign_in.as_str())
    }
}

fn judge(reply: &Reply) -> Result<Value, Fault> {
    // These answers explain what was wrong with the request. Others may repeat the key.
    let reason = kit::show(&reply.json().unwrap_or_default()["error"]["message"]);
    match reply.status {
        400 | 404 | 409 if !reason.is_empty() => Err(Fault::titled("Cloudinary Reported a Problem", reason)),
        420 => Err(kit::refused(429, SERVICE)),
        _ => kit::judge(reply, SERVICE),
    }
}

// ---- Files ----

/// What is kept of a file in the library.
fn asset(found: &Value) -> Option<Value> {
    let (id, url) = (text(found, "public_id"), kit::picture(&found["secure_url"]));
    let kind = Some(text(found, "resource_type")).filter(|kind| !kind.is_empty()).unwrap_or("image");
    if id.is_empty() || url.is_empty() || !matches!(kind, "image" | "video" | "raw") {
        return None;
    }
    let shown = matches!(text(found, "format"), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "tif" | "tiff") && kit::int(&found["bytes"]).is_some_and(|size| size <= VIEWABLE);
    Some(json!({"id": id, "url": url, "kind": kind, "shown": shown}))
}

/// The address at which Cloudinary delivers a changed version of a file.
fn delivered(cloud: &str, asset: &Value, change: &str) -> String {
    let id: String = text(asset, "id").split('/').map(|part| tezbar_extension_sdk::encode_component(part).replace("%3A", ":").replace('(', "%28").replace(')', "%29")).collect::<Vec<_>>().join("/");
    // Cloudinary wants a version in front of an id with folders.
    let version = if id.contains('/') { "v1/" } else { "" };
    format!("https://res.cloudinary.com/{cloud}/{}/upload/{change}/{version}{id}", text(asset, "kind"))
}

fn optimized(cloud: &str, asset: &Value) -> String {
    delivered(cloud, asset, "f_auto,q_auto")
}

/// The versions offered for one file: title, address, and the picture to show with it.
fn versions(cloud: &str, asset: &Value) -> Vec<(String, String, String)> {
    let original = text(asset, "url").to_owned();
    if asset["kind"] == "raw" {
        return vec![("Raw".into(), original, String::new())];
    }
    let picture = |url: &str| if asset["kind"] == "image" { url.to_owned() } else { String::new() };
    let best = optimized(cloud, asset);
    let mut all = vec![("Optimized".into(), best.clone(), picture(&best)), ("Raw".into(), original, picture(&best))];
    all.extend(RATIOS.iter().map(|ratio| {
        let url = delivered(cloud, asset, &format!("ar_{ratio},c_fill,f_auto,q_auto"));
        (format!("Resized to {ratio}"), url.clone(), picture(&url))
    }));
    all
}

// ---- Uploads ----

/// The kind of a picture, or nothing when the file is something else.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_lowercase();
    files::sniff(bytes).or_else(|| start.starts_with("%pdf-").then_some("pdf")).or_else(|| start.contains("<svg").then_some("svg"))
}

/// The picture on the clipboard with its kind and how a question names it. The app does not say
/// which file is on the clipboard, so a copied file is taken from the selection it came from.
async fn copied(ctx: &ExtensionContext) -> Result<(Vec<u8>, &'static str, String), Fault> {
    let nothing = |message: &str| Fault::titled("No Picture on the Clipboard", message);
    if let Ok(reply) = ctx.host("host.clipboard.read", json!({"format": "image"})).await {
        if let Some(bytes) = STANDARD.decode(text(&reply, "data")).ok().filter(|bytes| !bytes.is_empty()) {
            let kind = picture_kind(&bytes).ok_or_else(|| nothing("The clipboard holds a picture in an unknown format."))?;
            return Ok((bytes, kind, "The picture on the clipboard".into()));
        }
    }
    let content = ctx.host("host.clipboard.read", json!({"format": "content"})).await.unwrap_or_default();
    if content["hasFiles"] != true {
        return Err(nothing("Copy a picture, for example a screenshot, then try again."));
    }
    let mut chosen = files::selected(ctx).await;
    let Some(path) = chosen.pop().filter(|_| chosen.is_empty()) else {
        return Err(nothing("A copied file can be uploaded while it is the only file selected in its folder. Select it, or copy the picture itself, then try again."));
    };
    let title = files::name(&path);
    let bytes = kit::blocking(move || files::contents(&path, MOST)).await.map_err(|error| nothing(&error))?;
    let kind = picture_kind(&bytes).ok_or_else(|| nothing("The copied file is not a picture."))?;
    Ok((bytes, kind, format!("The picture \"{title}\"")))
}

impl Library {
    /// Asks, then uploads. `None` when the user said no.
    async fn upload(&self, ctx: &ExtensionContext) -> Result<Option<Value>, Fault> {
        let account = Account::new(&self.payload)?;
        let folder = kit::preference(&self.payload, "cloudinaryUploadFolder");
        let (what, body) = if self.command == "upload-url" {
            let raw = text(&self.payload["argumentValues"], "url").trim();
            let url = web::safe_link(raw).ok_or_else(|| Fault::titled("Not a Web Address", "Enter the address of a picture that starts with https:// or http:// and holds no password."))?;
            let fields = vec![("file".to_owned(), url.clone()), ("folder".to_owned(), folder.clone())];
            (format!("The file at {}", kit::clip(&url, 300)), Body::Form(fields))
        } else {
            let (bytes, kind, what) = copied(ctx).await?;
            let what = format!("{what} ({}, {})", kind.to_uppercase(), kit::bytes(&json!(bytes.len())));
            let part = reqwest::multipart::Part::bytes(bytes).file_name(format!("clipboard.{kind}"));
            (what, Body::Multipart(reqwest::multipart::Form::new().part("file", part).text("folder", folder.clone())))
        };
        let place = if folder.is_empty() { String::new() } else { format!(", into the folder {folder}") };
        let question = format!("{what} goes to the Cloudinary cloud {}{place}. Everybody who has its address can see it.", account.cloud);
        if !kit::confirm(ctx, "Upload to Cloudinary?", &question, "Upload").await? {
            return Ok(None);
        }
        let reply = account.post("image/upload").body(body).timeout(120).send().await.map_err(|error| kit::unsure(&error, "Look into your library before you upload again."))?;
        let answer = judge(&reply)?;
        asset(&answer).map(Some).ok_or_else(|| Fault::titled("Unexpected Answer", "Cloudinary did not say where the file is. Look into your library before you upload again."))
    }

    async fn page(&self, cursor: &str) -> Result<(Vec<Value>, String), Fault> {
        let account = Account::new(&self.payload)?;
        let value = |name: &str| text(&self.payload["argumentValues"], name).trim().to_owned();
        let (query, tag) = (value("query"), value("tag"));
        let mut parts = vec![];
        if !query.is_empty() {
            parts.push(query);
        }
        if !tag.is_empty() {
            parts.push(format!("tags:{tag}"));
        }
        let mut body = json!({"expression": parts.join(" AND "), "max_results": 30});
        if !cursor.is_empty() {
            body["next_cursor"] = json!(cursor);
        }
        let reply = kit::read(|| account.post("resources/search").body(Body::Json(body.clone()))).await?;
        let found = judge(&reply)?;
        let list = found["resources"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
        Ok((list.iter().filter_map(asset).collect(), text(&found, "next_cursor").to_owned()))
    }

    fn cloud(&self) -> String {
        kit::preference(&self.payload, "cloudinaryCloudName")
    }

    fn one(&self, asset: &Value, view: &mut View) -> (String, Value) {
        let rows = versions(&self.cloud(), asset).into_iter().map(|(title, url, picture)| {
            let copy = kit::copy(view, "Copy URL", &url, "Copied the URL");
            let open = view.action("Open in Browser", "open", url.as_str());
            let mut row = kit::row(&title, &title, "", "raycast-link", &[], vec![copy, open]);
            let shown = if picture.is_empty() { ui::escape_markdown(&url) } else { format!("![{title}]({picture})") };
            kit::aside(&mut row, &shown, vec![]);
            row
        });
        let rows = rows.collect();
        (kit::line(text(asset, "id")), ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search versions"}), rows))
    }

    fn results(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (cloud, found) = (self.cloud(), kit::array(&screen["assets"]));
        let again = kit::refresh(view);
        let tiles: Vec<Value> = found.iter().enumerate().map(|(index, asset)| {
            let show = view.action("View Item", "push", json!({"asset": asset}));
            let best = if asset["kind"] == "raw" { text(asset, "url").to_owned() } else { optimized(&cloud, asset) };
            let copy = kit::copy(view, "Copy Optimized URL", &best, "Copied the URL");
            let (image, glyph) = match text(asset, "kind") {
                "image" if asset["shown"] == true => (text(asset, "url").to_owned(), ""),
                "image" => (best, ""),
                "video" => (String::new(), "🎬"),
                _ => (String::new(), "📄"),
            };
            kit::tile(&format!("asset-{index}"), text(asset, "id"), "", &image, glyph, vec![show, copy, again.clone()])
        }).collect();
        let more = !text(screen, "cursor").is_empty();
        let body = if tiles.is_empty() {
            ui::empty("Grid.EmptyView", "No Assets Found", "Nothing in your library matches this search.", &[again])
        } else {
            ui::node("Grid.Section", json!({"title": "Results", "subtitle": found.len().to_string()}), tiles)
        };
        ("Search Assets".into(), ui::node("Grid", json!({"searchBarPlaceholder": "Filter the results", "pagination": {"hasMore": more, "pageSize": 30}}), vec![body]))
    }
}

impl App for Library {
    fn home(&self) -> Value {
        json!({"start": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["asset"].is_object() {
            return Ok(());
        }
        if self.command == "search" {
            let (assets, cursor) = self.page("").await?;
            kit::set(screen, "assets", assets);
            kit::set(screen, "cursor", cursor);
        } else {
            let uploaded = self.upload(ctx).await?;
            kit::set(screen, "asset", uploaded.unwrap_or_default());
        }
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let cursor = text(screen, "cursor").to_owned();
        if cursor.is_empty() {
            return Ok(());
        }
        let (next, cursor) = self.page(&cursor).await?;
        let mut assets = kit::array(&screen["assets"]).to_vec();
        assets.extend(next);
        // A view has room for a limited number of tiles.
        let full = assets.len() >= 600;
        kit::set(screen, "assets", assets);
        kit::set(screen, "cursor", if full { String::new() } else { cursor });
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["asset"].is_object() {
            return self.one(&screen["asset"], view);
        }
        if self.command == "search" {
            return self.results(screen, view);
        }
        let again = view.action("Upload", "refresh", Value::Null);
        ("Cloudinary".into(), ui::node("List", json!({}), vec![ui::empty("List.EmptyView", "Not Uploaded", "Nothing was sent.", &[again])]))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Library { command: command.to_owned(), payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_addresses_of_the_same_file() {
        let found = asset(&json!({"public_id": "мои/a b(1)", "secure_url": "https://res.cloudinary.com/c/image/upload/v9/x.png", "resource_type": "image", "format": "png", "bytes": 10})).unwrap();
        assert_eq!(found["shown"], true);
        let all = versions("c", &found);
        assert_eq!(all[0].1, "https://res.cloudinary.com/c/image/upload/f_auto,q_auto/v1/%D0%BC%D0%BE%D0%B8/a%20b%281%29");
        assert_eq!((all[1].0.as_str(), all[1].1.as_str()), ("Raw", "https://res.cloudinary.com/c/image/upload/v9/x.png"));
        assert!(all[2].1.contains("/ar_16:9,c_fill,f_auto,q_auto/") && all.len() == 9);
        let video = asset(&json!({"public_id": "v", "secure_url": "https://a.b/v.mp4", "resource_type": "video"})).unwrap();
        assert_eq!(versions("c", &video)[0], ("Optimized".into(), "https://res.cloudinary.com/c/video/upload/f_auto,q_auto/v".into(), String::new()));
        let raw = asset(&json!({"public_id": "r", "secure_url": "https://a.b/r.zip", "resource_type": "raw"})).unwrap();
        assert_eq!(versions("c", &raw).len(), 1);
        for bad in [json!(null), json!({"public_id": "a"}), json!({"public_id": "a", "secure_url": "javascript:x"}), json!({"public_id": "a", "secure_url": "https://a.b", "resource_type": "../x"})] {
            assert_eq!(asset(&bad), None);
        }
    }

    #[test]
    fn the_account_comes_from_the_settings() {
        let of = |cloud: &str, key: &str, secret: &str| Account::new(&json!({"preferences": {"cloudinaryCloudName": cloud, "cloudinaryApiKey": key, "cloudinaryApiSecret": secret}}));
        assert_eq!(of(" demo ", "1", "s").unwrap().sign_in, "Basic MTpz");
        for (cloud, key, secret) in [("", "1", "s"), ("a/../b", "1", "s"), ("demo", "", "s"), ("demo", "1", "")] {
            assert!(of(cloud, key, secret).is_err_and(|fault| fault.setup));
        }
    }

    #[test]
    fn only_pictures_are_uploaded() {
        assert_eq!((picture_kind(b"<?xml version=\"1.0\"?><SVG>"), picture_kind(b"%PDF-1.7"), picture_kind(b"MZ"), picture_kind(b"")), (Some("svg"), Some("pdf"), None, None));
    }
}
