//! Requests to Microsoft Graph, and what its answers say about a file.
use super::signin::{self, Access};
use crate::{
    files,
    kit::{self, array, text, Fault},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const BASE: &str = "https://graph.microsoft.com/v1.0";
const FIELDS: &str = "$expand=thumbnails&$select=id,name,size,webUrl,webDavUrl,createdDateTime,lastModifiedDateTime,folder,file,parentReference,createdBy,lastModifiedBy,thumbnails,image,photo,video,location";
const PAGE: usize = 50;

/// `path` below the service, or a full address of the service, as it gives for further pages.
fn address(path: &str) -> Result<String, Fault> {
    if path.starts_with(&format!("{BASE}/")) {
        return Ok(path.to_owned());
    }
    // Tokens go to Microsoft Graph and nowhere else.
    if !path.starts_with('/') {
        return Err("Microsoft gave an address that does not belong to it".into());
    }
    Ok(format!("{BASE}{path}"))
}

/// Sends a request with the token. A refused token is renewed once.
async fn send(ctx: &ExtensionContext, repeat: bool, make: impl Fn() -> web::Request) -> Result<web::Reply, Fault> {
    let mut renew = false;
    loop {
        let Access::Ready(token) = signin::access(ctx, false, renew).await? else {
            return Err(Fault::titled("Not Signed In", "Your Microsoft sign-in has ended. Refresh to sign in again."));
        };
        let request = || make().bearer(&token).header("Accept", "application/json");
        let reply = if repeat {
            kit::read(request).await?
        } else {
            // Without an answer nobody knows whether it happened.
            request().send().await.map_err(|error| format!("{error} The change may still have gone through; look before trying again."))?
        };
        if reply.status == 401 && !renew {
            renew = true;
            continue;
        }
        return Ok(reply);
    }
}

/// Microsoft explains many refusals in words.
fn judge(reply: web::Reply) -> Result<Value, Fault> {
    if reply.ok() {
        if reply.body.is_empty() {
            return Ok(Value::Null);
        }
        return reply.json().map_err(|_| Fault::titled("Unreadable Answer", "Microsoft sent something that is not valid JSON. Try again later."));
    }
    let mut fault = kit::refused(reply.status, "Microsoft");
    let said = reply.json().map(|answer| ui::clean_line(text(&answer["error"], "message"), 200)).unwrap_or_default();
    if !said.is_empty() && !matches!(reply.status, 401 | 429 | 500..=599) {
        fault.message = format!("{} It says: {said}", fault.message);
    }
    Err(fault)
}

pub async fn get(ctx: &ExtensionContext, path: &str) -> Result<Value, Fault> {
    let url = address(path)?;
    judge(send(ctx, true, || web::Request::get(url.as_str())).await?)
}

/// Whether something exists at this path.
pub async fn exists(ctx: &ExtensionContext, path: &str) -> Result<bool, Fault> {
    let url = address(path)?;
    let reply = send(ctx, true, || web::Request::get(url.as_str())).await?;
    if reply.status == 404 {
        return Ok(false);
    }
    judge(reply).map(|_| true)
}

/// A question that has to be a POST, such as `$batch` with reads only.
async fn question(ctx: &ExtensionContext, path: &str, body: &Value) -> Result<Value, Fault> {
    let url = address(path)?;
    judge(send(ctx, true, || web::Request::post(url.as_str(), body.clone())).await?)
}

/// A change. It is sent once.
pub async fn post(ctx: &ExtensionContext, path: &str, body: &Value) -> Result<Value, Fault> {
    let url = address(path)?;
    judge(send(ctx, false, || web::Request::post(url.as_str(), body.clone())).await?)
}

pub async fn delete(ctx: &ExtensionContext, path: &str) -> Result<(), Fault> {
    let url = address(path)?;
    judge(send(ctx, false, || web::Request::new(Method::DELETE, url.as_str())).await?).map(|_| ())
}

pub async fn put(ctx: &ExtensionContext, path: &str, bytes: &[u8]) -> Result<Value, Fault> {
    let url = address(path)?;
    let make = || {
        let body = web::Body::Bytes(bytes.to_vec(), "application/octet-stream".into());
        web::Request::new(Method::PUT, url.as_str()).body(body).timeout(180)
    };
    judge(send(ctx, false, make).await?)
}

fn part(raw: &str) -> String {
    sdk::encode_component(raw)
}

pub fn item_path(item: &Value) -> String {
    format!("/drives/{}/items/{}", part(text(&item["parentReference"], "driveId")), part(text(item, "id")))
}

/// A folder of a drive; an empty id is its top.
pub fn folder_path(drive: &str, folder: &str) -> String {
    match folder {
        "" => format!("/drives/{}/root", part(drive)),
        id => format!("/drives/{}/items/{}", part(drive), part(id)),
    }
}

/// Something in a folder by its name.
pub fn child_path(folder: &str, name: &str) -> String {
    format!("{folder}:/{}:", part(name))
}

/// A page of files, and the address of the next page.
pub struct Page {
    pub items: Vec<Value>,
    pub next: Option<String>,
}

pub async fn page(ctx: &ExtensionContext, path: &str) -> Result<Page, Fault> {
    let answer = get(ctx, path).await?;
    let good = |item: &&Value| !text(item, "id").is_empty() && !text(item, "name").is_empty();
    Ok(Page { items: array(&answer["value"]).iter().filter(good).cloned().collect(), next: answer["@odata.nextLink"].as_str().map(str::to_owned) })
}

/// The address of a listing, or of a search in the folder and everything below it.
pub fn listing(folder: &str, query: &str, by_date: bool) -> String {
    if query.is_empty() {
        return format!("{folder}/children?$top={PAGE}&$orderby={}&{FIELDS}", part("name asc"));
    }
    let order = if by_date { format!("$orderby={}&", part("lastModifiedDateTime desc")) } else { String::new() };
    // A quote ends the text in this language unless it is doubled.
    format!("{folder}/search(q='{}')?$top={PAGE}&{order}{FIELDS}", part(&query.replace('\'', "''")))
}

/// Own drive first, then the libraries of the SharePoint sites that a work account follows.
/// The second value says how many sites could not be read.
pub async fn drives(ctx: &ExtensionContext) -> Result<(Vec<Value>, usize), Fault> {
    const WANTED: &str = "$select=id,name,driveType,webUrl";
    let short = |drive: &Value, title: String| json!({"id": drive["id"], "type": drive["driveType"], "title": ui::clean_line(&title, 120)});
    let own = get(ctx, &format!("/me/drive?{WANTED}")).await?;
    if text(&own, "id").is_empty() {
        return Err(Fault::titled("No OneDrive", "This Microsoft account has no OneDrive."));
    }
    let business = own["driveType"] == "business";
    let mut all = vec![short(&own, drive_name(text(&own, "driveType")).into())];
    if !business {
        return Ok((all, 0));
    }
    let Ok(sites) = get(ctx, "/me/followedSites?$select=id,name,displayName,webUrl").await else { return Ok((all, 1)) };
    let sites: Vec<Value> = array(&sites["value"]).iter().filter(|s| !text(s, "id").is_empty()).take(30).cloned().collect();
    let answers = kit::fan_out(sites, 5, |site| {
        let ctx = ctx.clone();
        async move {
            let found = get(&ctx, &format!("/sites/{}/drives?{WANTED}", part(text(&site, "id")))).await;
            (site, found)
        }
    })
    .await;
    let mut failed = 0;
    for (site, found) in answers {
        let Ok(found) = found else {
            failed += 1;
            continue;
        };
        let name = Some(text(&site, "displayName")).filter(|n| !n.is_empty()).unwrap_or(text(&site, "name"));
        all.extend(array(&found["value"]).iter().filter(|d| !text(d, "id").is_empty()).map(|d| short(d, format!("{name}: {}", text(d, "name")))));
    }
    Ok((all, failed))
}

/// A path such as "drives/x/items/y" that a recent entry refers to.
fn is_reference(raw: &str) -> bool {
    raw.contains("drives/") && raw.contains("/items/") && raw.len() < 1000 && !raw.contains("..") && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b"/!-_.,%()'=:".contains(&b))
}

/// Files used lately, newest first. `None` when this account has no such list.
pub async fn recent(ctx: &ExtensionContext) -> Result<Option<Vec<Value>>, Fault> {
    let path = format!("{BASE}/me/insights/used?$orderby={}&$top=100", part("LastUsed/LastAccessedDateTime desc"));
    let reply = send(ctx, true, || web::Request::get(path.as_str())).await?;
    // Personal accounts, and organizations that turned this off, get one of these.
    if matches!(reply.status, 400 | 403 | 404 | 405 | 501) {
        return Ok(None);
    }
    let answer = judge(reply)?;
    let entries: Vec<(String, String)> = array(&answer["value"])
        .iter()
        .filter(|entry| entry["resourceReference"]["type"] != "microsoft.graph.siteItem")
        .map(|entry| (text(&entry["resourceReference"], "id").to_owned(), text(&entry["lastUsed"], "lastAccessedDateTime").to_owned()))
        .filter(|(id, _)| is_reference(id))
        .collect();
    let mut found = vec![];
    for batch in entries.chunks(20) {
        let requests: Vec<Value> = batch.iter().enumerate().map(|(index, (id, _))| json!({"id": index.to_string(), "method": "GET", "url": format!("/{id}?{FIELDS}")})).collect();
        let answer = question(ctx, "/$batch", &json!({"requests": requests})).await?;
        // Answers come in any order.
        let answers = array(&answer["responses"]);
        for (index, (_, used)) in batch.iter().enumerate() {
            let own = answers.iter().find(|a| a["id"] == index.to_string().as_str() && a["status"] == 200);
            let Some(mut item) = own.map(|a| a["body"].clone()).filter(|item| item["file"].is_object() && !text(item, "id").is_empty()) else { continue };
            item["used"] = json!(used);
            if !found.iter().any(|known: &Value| known["id"] == item["id"]) {
                found.push(item);
            }
        }
        if found.len() >= 50 {
            found.truncate(50);
            break;
        }
    }
    Ok(Some(found))
}

pub fn drive_name(kind: &str) -> &'static str {
    match kind {
        "documentLibrary" => "SharePoint",
        "business" => "OneDrive for Business",
        _ => "OneDrive",
    }
}

pub fn is_folder(item: &Value) -> bool {
    item["folder"].is_object()
}

/// "Documents › Letters", from "/drives/x/root:/Documents/Letters".
fn place(item: &Value) -> String {
    let path = text(&item["parentReference"], "path");
    let below = path.split_once("root:").map(|(_, rest)| rest).unwrap_or_default();
    // The service writes this path with percent signs in some answers.
    let read = url::form_urlencoded::parse(format!("p={}", below.replace('+', "%2B").replace('&', "%26")).as_bytes()).next().map(|(_, value)| value.into_owned()).unwrap_or_default();
    let parts: Vec<&str> = read.split('/').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() { "Top folder".into() } else { parts.join(" › ") }
}

/// The program of Microsoft Office for a file: its name, and the start of its address.
pub fn office(name: &str) -> Option<(&'static str, &'static str)> {
    let (_, extension) = files::split_name(name);
    Some(match extension.to_ascii_lowercase().as_str() {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" => ("Word", "ms-word"),
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" | "csv" => ("Excel", "ms-excel"),
        "ppt" | "pptx" | "pptm" | "pot" | "potx" | "potm" | "pps" | "ppsx" | "ppsm" => ("PowerPoint", "ms-powerpoint"),
        _ => return None,
    })
}

pub fn thumbnail(item: &Value, sizes: &[&str]) -> Option<String> {
    let all = &item["thumbnails"][0];
    let link = sizes.iter().find_map(|size| web::safe_link(text(&all[*size], "url")))?;
    (link.starts_with("https://") && !link.contains(['(', ')', '<', '>', ' ', '"'])).then_some(link)
}

/// Everything worth knowing about a file, for the side panel.
pub fn facts(item: &Value) -> Vec<(String, String)> {
    let number = |value: &Value| value.as_f64().filter(|n| n.is_finite() && *n > 0.0);
    let sides = |value: &Value| Some(format!("{} × {}", value["width"].as_u64()?, value["height"].as_u64()?));
    let (photo, video, location) = (&item["photo"], &item["video"], &item["location"]);
    let kind = if is_folder(item) { "Folder".into() } else { Some(text(&item["file"], "mimeType")).filter(|m| !m.is_empty()).unwrap_or("File").to_owned() };
    let shutter = number(&photo["exposureNumerator"]).zip(number(&photo["exposureDenominator"]));
    let place_on_earth = location["latitude"].as_f64().zip(location["longitude"].as_f64());
    let channels = match video["audioChannels"].as_u64() {
        Some(1) => "Mono".into(),
        Some(2) => "Stereo".into(),
        Some(n) if n > 0 => n.to_string(),
        _ => String::new(),
    };
    let list = [
        ("Name", text(item, "name").to_owned()),
        ("Drive", drive_name(text(&item["parentReference"], "driveType")).into()),
        ("Where", place(item)),
        ("Type", kind),
        ("Size", item["size"].as_u64().map(files::size).unwrap_or_default()),
        ("Items", item["folder"]["childCount"].as_u64().map(|n| n.to_string()).unwrap_or_default()),
        ("Dimensions", sides(&item["image"]).unwrap_or_default()),
        ("Last Accessed", kit::moment(text(item, "used"))),
        ("Created", kit::moment(text(item, "createdDateTime"))),
        ("Created By", text(&item["createdBy"]["user"], "displayName").into()),
        ("Modified", kit::moment(text(item, "lastModifiedDateTime"))),
        ("Modified By", text(&item["lastModifiedBy"]["user"], "displayName").into()),
        ("Captured", kit::moment(text(photo, "takenDateTime"))),
        ("Camera", format!("{} {}", text(photo, "cameraMake"), text(photo, "cameraModel")).trim().into()),
        ("ISO", photo["iso"].as_u64().map(|n| n.to_string()).unwrap_or_default()),
        ("Aperture", number(&photo["fNumber"]).map(|n| format!("ƒ/{n}")).unwrap_or_default()),
        ("Shutter Speed", shutter.map(|(top, bottom)| if bottom > top { format!("1/{:.0} s", bottom / top) } else { format!("{:.1} s", top / bottom) }).unwrap_or_default()),
        ("Focal Length", number(&photo["focalLength"]).map(|n| format!("{n} mm")).unwrap_or_default()),
        ("Location", place_on_earth.map(|(a, b)| format!("{a:.5}, {b:.5}")).unwrap_or_default()),
        ("Duration", video["duration"].as_u64().map(|ms| ms / 1000).map(|s| format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)).unwrap_or_default()),
        ("Resolution", sides(video).unwrap_or_default()),
        ("Frame Rate", number(&video["frameRate"]).map(|n| format!("{n:.0} fps")).unwrap_or_default()),
        ("Bitrate", number(&video["bitrate"]).map(|n| format!("{:.1} Mbit/s", n / 1_000_000.0)).unwrap_or_default()),
        ("Audio Format", text(video, "audioFormat").into()),
        ("Audio Channels", channels),
    ];
    list.into_iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| (name.to_owned(), value)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_stay_with_microsoft() {
        assert_eq!(address("/me").unwrap(), "https://graph.microsoft.com/v1.0/me");
        assert!(address("https://graph.microsoft.com/v1.0/x?y").is_ok());
        for bad in ["https://evil.example/v1.0/", "https://graph.microsoft.com.evil.example/", "https://graph.microsoft.com/v1.0.evil/", "me", ""] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn searches_are_escaped() {
        let path = listing(&folder_path("d!1", ""), "it's; Мир & co", true);
        assert!(path.starts_with("/drives/d%211/root/search(q='it%27%27s%3B%20%D0%9C") || path.starts_with("/drives/d!1/root/search(q='it''s"), "{path}");
        assert!(path.contains("%26") && path.contains("lastModifiedDateTime%20desc"), "{path}");
        assert!(listing(&folder_path("d", "f/../x"), "", false).starts_with("/drives/d/items/f%2F..%2Fx/children?"));
        assert_eq!(child_path("/drives/d/root", "a b#.txt"), "/drives/d/root:/a%20b%23.txt:");
    }

    #[test]
    fn references_are_plain_paths() {
        assert!(is_reference("drives/b!x-_/items/01AB") && is_reference("sites/a.sharepoint.com,1,2/drives/b/items/c"));
        for bad in ["", "drives/x/../items/y", "drives/x/items/y?a=b", "https://evil/drives/x/items/у", "sites/x"] {
            assert!(!is_reference(bad), "{bad}");
        }
    }

    #[test]
    fn a_file_is_described() {
        let item = json!({"name": "Фото.jpg", "size": 1500, "file": {"mimeType": "image/jpeg"}, "parentReference": {"driveType": "business", "path": "/drives/x/root:/My%20Docs/a+b"},
            "photo": {"exposureNumerator": 1, "exposureDenominator": 200, "fNumber": 2.8, "cameraMake": "A"}, "video": {"duration": 3_725_000, "audioChannels": 2}, "image": {"width": 4, "height": 3}});
        let found = facts(&item);
        for (name, value) in [("Where", "My Docs › a+b"), ("Size", "1.5 KB"), ("Drive", "OneDrive for Business"), ("Shutter Speed", "1/200 s"), ("Aperture", "ƒ/2.8"), ("Camera", "A"), ("Duration", "1:02:05"), ("Audio Channels", "Stereo"), ("Dimensions", "4 × 3")] {
            assert!(found.contains(&(name.into(), value.into())), "{name} in {found:?}");
        }
        assert_eq!(facts(&json!({"folder": {}}))[1], ("Where".into(), "Top folder".into()));
        assert_eq!((office("a.DOCX").map(|o| o.0), office("docx"), office("a.txt")), (Some("Word"), None, None));
        assert_eq!(thumbnail(&json!({"thumbnails": [{"small": {"url": "http://x.example/a"}}]}), &["small"]), None);
    }
}
