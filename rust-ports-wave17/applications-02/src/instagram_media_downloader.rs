//! Instagram Media Downloader. Tezbar cannot read browser tabs, so what Instagram shows only to
//! signed-in people comes from a page source that the user copies.
mod page;

use crate::{
    files,
    kit::{self, After, App, Fault, View},
};
use page::{Link, Media};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LARGEST: u64 = 4 * 1024 * 1024 * 1024;
/// The public numbers with which Instagram's own web page asks for a post.
const QUERY: &str = "8845758582119845";
const APP: &str = "936619743392459";

/// How to hand over a page that only signed-in people see.
const COPY_PAGE: &str = "Open it in your browser while signed in to Instagram, press Ctrl+U (Option+Command+U on a Mac) to see the page source, select and copy all of it, then run this command again.";

/// Diagnostics of the "Debug Logging" setting. They never contain addresses of files.
fn log(payload: &Value, line: &str) {
    if payload["preferences"]["verboseLogging"] == true {
        eprintln!("instagram-media-downloader: {line}");
    }
}

/// What the page source on the clipboard says about `link`.
async fn copied(ctx: &ExtensionContext, link: &Link) -> Option<Vec<Media>> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.ok()?;
    let text = match reply {
        Value::String(text) => text,
        other => kit::text(&other, "text").to_owned(),
    };
    let link = link.clone();
    files::blocking(move || Ok(page::is_page(&text).then(|| page::from_page(&text, &link)).flatten())).await.ok()?
}

async fn direct(code: &str) -> Result<Vec<Media>, Fault> {
    let variables = sdk::encode_component(&json!({"shortcode": code}).to_string());
    let url = format!("https://www.instagram.com/graphql/query?doc_id={QUERY}&variables={variables}");
    let request = || {
        web::Request::get(url.as_str())
            .header("X-IG-App-ID", APP)
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Origin", "https://www.instagram.com")
            .header("Referer", format!("https://www.instagram.com/p/{code}/"))
    };
    let reply = kit::read(request).await?;
    let limited = || Fault::titled("Instagram Wants a Sign-In", "Instagram did not answer without a sign-in, or was asked too often.");
    match reply.status {
        200 => {}
        401 | 429 => return Err(limited()),
        400 | 403 | 404 => return Err(Fault::titled("Not Available", "The post is private, was deleted, or the link is wrong.")),
        status => return Err(kit::refused(status, "Instagram")),
    }
    let post = reply.json().map(|answer| answer["data"]["xdt_shortcode_media"].clone());
    match post {
        Ok(post) if post.is_object() => page::from_query(&post).ok_or_else(|| Fault::titled("Not Readable", "Instagram's answer does not hold all files of this post.")),
        _ => Err(limited()),
    }
}

/// The page for embedding shows single photos without a sign-in.
async fn embedded(code: &str) -> Option<Vec<Media>> {
    let reply = web::Request::get(format!("https://www.instagram.com/p/{code}/embed/captioned/")).send().await.ok()?;
    if reply.ok() { page::from_embed(&reply.text()) } else { None }
}

async fn find(ctx: &ExtensionContext, link: &Link, payload: &Value) -> Result<Vec<Media>, Fault> {
    let from_browser = kit::text(&payload["preferences"], "downloadMethod") != "instagram";
    let Link::Post(code) = link else {
        let found = copied(ctx, link).await;
        log(payload, &format!("copied page: {}", found.is_some()));
        return found.ok_or_else(|| Fault::titled("Instagram Shows Stories Only After a Sign-In", COPY_PAGE));
    };
    if from_browser {
        if let Some(found) = copied(ctx, link).await {
            log(payload, "found in the copied page");
            return Ok(found);
        }
    }
    let fault = match direct(code).await {
        Ok(found) => {
            log(payload, "found by asking Instagram");
            return Ok(found);
        }
        Err(fault) => fault,
    };
    log(payload, &format!("asking Instagram: {}", fault.title));
    if let Some(found) = embedded(code).await {
        log(payload, "found in the page for embedding");
        return Ok(found);
    }
    if !from_browser {
        if let Some(found) = copied(ctx, link).await {
            log(payload, "found in the copied page");
            return Ok(found);
        }
    }
    Err(Fault { message: format!("{} You can still get what you see yourself: {COPY_PAGE}", fault.message), ..fault })
}

fn extension(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "image/avif" => "avif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        _ => return None,
    })
}

/// Downloads everything first and only then gives the files their names, so that a failure in the
/// middle leaves nothing behind.
async fn download(media: Vec<(Media, String)>, setting: &str) -> Result<(PathBuf, usize), Fault> {
    let now = chrono::Utc::now().timestamp();
    if media.iter().any(|(m, _)| page::expires(&m.url).is_some_and(|end| end <= now + 30)) {
        return Err(Fault::titled("The Copied Page Is Too Old", "Its file addresses have expired. Reload the page in your browser and copy its source again."));
    }
    let folder = files::folder(setting).await?;
    let count = media.len();
    let fetched = kit::fan_out(media, 3, |(media, name)| {
        let folder = folder.clone();
        async move {
            let got = files::fetch(&media.url, &folder, LARGEST, None).await?;
            let extension = extension(&got.mime).ok_or("Instagram sent something that is neither a photo nor a video")?;
            Ok::<_, String>((got.temp, format!("{name}.{extension}")))
        }
    })
    .await;
    let ready = fetched.into_iter().collect::<Result<Vec<_>, _>>().map_err(|error| Fault::titled("Download Failed", error))?;
    if ready.len() != count {
        return Err(Fault::titled("Download Failed", "A download ended unexpectedly. Try again."));
    }
    let place = |(temp, name): (tempfile::TempPath, String), folder: &Path| files::place(temp, folder, &name);
    let last = files::blocking(move || {
        let mut last = folder.clone();
        for file in ready {
            last = place(file, &folder)?;
        }
        Ok(last)
    })
    .await?;
    Ok((last, count))
}

fn named(link: &Link, media: Vec<Media>) -> Vec<(Media, String)> {
    let stem = match link {
        Link::Post(code) => code.clone(),
        Link::Story(..) => format!("story-{}", media.first().map(|m| m.id.as_str()).unwrap_or_default()),
        Link::Highlight(id) => format!("highlight-{id}"),
    };
    let many = media.len() > 1 || matches!(link, Link::Highlight(_));
    media.into_iter().enumerate().map(|(index, media)| (media, if many { format!("{stem}-{}", index + 1) } else { stem.clone() })).collect()
}

fn said(count: usize, last: &Path) -> String {
    if count == 1 {
        return format!("Saved {}", last.to_string_lossy());
    }
    let folder = last.parent().unwrap_or(last);
    format!("Saved {} in {}", files::plural(count, "file"), folder.to_string_lossy())
}

/// The two commands without a window.
async fn fetch_post(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let raw = kit::text(&payload["argumentValues"], "instagramUrl");
    let link = match page::parse(raw) {
        Some(Link::Highlight(_)) => return Err("This is the link of a highlight. Use the command Download Instagram Highlight Story for it.".into()),
        Some(link) => link,
        None => return Err("This is not the link of an Instagram post, reel or story. Copy it with Share > Copy Link.".into()),
    };
    let media = find(ctx, &link, payload).await?;
    let (last, count) = download(named(&link, media), kit::text(&payload["preferences"], "mediaDownloadPath")).await?;
    Ok(sdk::no_view(&said(count, &last)))
}

struct Highlight;

fn stored(value: &Value) -> Media {
    let [url, picture, id] = ["url", "picture", "id"].map(|name| kit::text(value, name).to_owned());
    Media { url, picture, id, video: value["video"] == true }
}

impl App for Highlight {
    fn home(&self, payload: &Value) -> Value {
        json!({"link": kit::text(&payload["argumentValues"], "instagramUrl"), "folder": kit::text(&payload["preferences"], "mediaDownloadPath")})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let Some(link @ Link::Highlight(_)) = page::parse(kit::text(screen, "link")) else {
            return Ok(());
        };
        if let Some(found) = copied(ctx, &link).await {
            let items = named(&link, found).into_iter().map(|(m, name)| json!({"url": m.url, "picture": m.picture, "id": m.id, "video": m.video, "name": name, "chosen": false}));
            screen["items"] = items.collect();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Instagram Highlight".to_owned();
        let address = match page::parse(kit::text(screen, "link")) {
            Some(link @ Link::Highlight(_)) => link.address(),
            _ => {
                let markdown = "# This Is Not the Link of a Highlight\n\nIt has to look like `instagram.com/stories/highlights/` followed by a number. Open the highlight in your browser and copy its address.";
                return (title, ui::node("Detail", json!({"markdown": markdown, "actionIds": []}), vec![]));
            }
        };
        let items = kit::array(&screen["items"]);
        if items.is_empty() {
            let markdown = "# Copy the Page of This Highlight\n\nInstagram shows highlights only to people who are signed in, so your browser has to help:\n\n\
                1. Open the highlight in your browser and wait until it plays.\n2. Press **Ctrl+U** (on a Mac **Option+Command+U**) to see the page source.\n\
                3. Select all of it and copy it.\n4. Come back and choose **Read Copied Page**.\n\nThe copied page is only read, never saved or sent anywhere.";
            let ids = vec![view.action("Open in Browser", "open", address.as_str()), view.action("Read Copied Page", "read", Value::Null)];
            return (title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]));
        }
        let chosen = items.iter().filter(|i| i["chosen"] == true).count();
        let rows = items.iter().enumerate().map(|(index, item)| {
            let on = item["chosen"] == true;
            let mut ids = vec![view.action(if on { "Deselect" } else { "Select" }, "choose", json!(index))];
            if chosen > 0 {
                ids.push(view.action(&format!("Download Selected ({chosen})"), "download", Value::Null));
                ids.push(view.action("Save Selected URLs as JSON", "save-urls", Value::Null));
            }
            ids.push(view.action("Download This One", "download", json!(index)));
            ids.push(view.action("Select All", "all", json!(true)));
            if chosen > 0 {
                ids.push(view.action("Deselect All", "all", json!(false)));
            }
            ids.push(view.action("Open in Browser", "open", address.as_str()));
            ids.push(view.action("Read Copied Page Again", "read", Value::Null));
            let number = format!("{}{}", if on { "✓ " } else { "" }, index + 1);
            let picture = kit::text(item, "picture");
            let content = if picture.is_empty() { "▶" } else { picture };
            ui::node("Grid.Item", json!({"id": index.to_string(), "title": number, "subtitle": if item["video"] == true { "Video" } else { "Photo" }, "content": content, "actionIds": ids}), vec![])
        });
        let rows = rows.collect();
        let note = format!("{}, {chosen} selected", files::plural(items.len(), "item"));
        (title, ui::node("Grid", json!({"columns": 5, "searchBarPlaceholder": "Filter by number"}), vec![ui::node("Grid.Section", json!({"title": note}), rows)]))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mut items = kit::array(&screen["items"]).to_vec();
        let index = data.as_u64().and_then(|n| usize::try_from(n).ok());
        match verb {
            "choose" => {
                if let Some(item) = index.and_then(|i| items.get_mut(i)) {
                    item["chosen"] = json!(item["chosen"] != true);
                }
            }
            "all" => items.iter_mut().for_each(|item| item["chosen"] = data.clone()),
            "read" => {
                let before = screen["items"].take();
                self.load(ctx, screen).await?;
                if screen["items"].is_null() {
                    screen["items"] = before;
                    return Err(Fault::titled("Not in the Clipboard", "The clipboard does not hold the page source of this highlight. Copy all of the source after the highlight has started to play."));
                }
                return Ok(After::Redraw);
            }
            "download" => {
                let wanted = items.iter().enumerate().filter(|(i, item)| index.map_or(item["chosen"] == true, |one| one == *i));
                let wanted = wanted.map(|(_, item)| (stored(item), kit::text(item, "name").to_owned())).collect();
                let (last, count) = download(wanted, kit::text(screen, "folder")).await?;
                return Ok(After::Said("Done".into(), said(count, &last)));
            }
            "save-urls" => {
                let wanted: Vec<Value> = items.iter().filter(|i| i["chosen"] == true).map(|i| json!({"img": i["picture"], "url": i["url"]})).collect();
                let text = serde_json::to_vec_pretty(&wanted).map_err(|_| "The addresses could not be written")?;
                let folder = files::folder(kit::text(screen, "folder")).await?;
                let path = files::save(&folder, "highlight-urls.json", text).await?;
                return Ok(After::Said("Done".into(), format!("Saved {} to {}", files::plural(wanted.len(), "URL"), path.to_string_lossy())));
            }
            _ => {}
        }
        screen["items"] = Value::Array(items);
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "download-instagram-highlight-story" {
        return kit::serve(&Highlight, ctx, op, payload, state).await;
    }
    if op == "extension:run-command" {
        return fetch_post(ctx, payload).await;
    }
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_named_after_the_link() {
        let media = |id: &str| Media { url: String::new(), video: false, picture: String::new(), id: id.into() };
        let names = |link: Link, count: usize| named(&link, (0..count).map(|i| media(&format!("{i}7"))).collect()).into_iter().map(|(_, name)| name).collect::<Vec<_>>();
        assert_eq!(names(Link::Post("Ab".into()), 1), ["Ab"]);
        assert_eq!(names(Link::Post("Ab".into()), 2), ["Ab-1", "Ab-2"]);
        assert_eq!(names(Link::Story("me".into(), None), 1), ["story-07"]);
        assert_eq!(names(Link::Highlight("9".into()), 1), ["highlight-9-1"]);
        assert_eq!((extension("video/mp4"), extension("text/html")), (Some("mp4"), None));
    }
}
