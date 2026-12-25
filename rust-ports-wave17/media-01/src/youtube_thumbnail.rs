//! YouTube Thumbnail: every size of a video's preview picture, and the videos looked at before.
use crate::shared::{self, cached, change_top, query, top, Step};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const TITLE: &str = "YouTube Thumbnail";
const HISTORY: &str = "history";
const MOST: usize = 20;
/// Key, title, file name and size in pixels.
const SIZES: [(&str, &str, &str, &str); 5] = [
    ("maxres", "Max Resolution", "maxresdefault", "1280 × 720"),
    ("sd", "Standard Definition", "sddefault", "640 × 480"),
    ("hq", "High Quality", "hqdefault", "480 × 360"),
    ("mq", "Medium Quality", "mqdefault", "320 × 180"),
    ("default", "Default", "default", "120 × 90"),
];

/// The id of the video in a YouTube link, also when the link has no `https://`.
pub fn video_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4096 {
        return None;
    }
    let url = Url::parse(raw).or_else(|_| Url::parse(&format!("https://{raw}"))).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    let host = url.host_str()?.to_ascii_lowercase();
    let host = ["www.", "m.", "music."].iter().find_map(|start| host.strip_prefix(start)).unwrap_or(&host);
    let mut path = url.path_segments()?.filter(|part| !part.is_empty());
    let id = match host {
        "youtu.be" => path.next()?.to_owned(),
        "youtube.com" | "youtube-nocookie.com" => match path.next()? {
            "watch" => url.query_pairs().find(|(name, _)| name == "v")?.1.into_owned(),
            "embed" | "shorts" | "live" | "v" => path.next()?.to_owned(),
            _ => return None,
        },
        _ => return None,
    };
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).then_some(id)
}

pub fn watch_page(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

/// The address of one size, or nothing when the video does not have it.
async fn look(id: String, file: &'static str) -> Result<Option<String>, String> {
    let mut problem = None;
    for host in ["i.ytimg.com", "img.youtube.com"] {
        let url = format!("https://{host}/vi/{id}/{file}.jpg");
        match web::Request::new(Method::HEAD, url.as_str()).send().await {
            Ok(reply) if reply.ok() => return Ok(Some(url)),
            Ok(reply) if reply.status == 404 => {}
            Ok(reply) => problem = reply.success().err(),
            Err(reason) => problem = Some(reason),
        }
    }
    problem.map_or(Ok(None), Err)
}

/// All sizes that exist, the largest first.
async fn sizes(id: &str, fresh: bool) -> Result<Arc<Value>, String> {
    cached(&format!("thumbnails {id}"), fresh, async {
        let jobs = SIZES.map(|(key, _, file, _)| (key, tokio::spawn(look(id.to_owned(), file))));
        let (mut found, mut problem) = (vec![], None);
        for (key, job) in jobs {
            match job.await.map_err(|_| "The search was interrupted")? {
                Ok(Some(url)) => found.push(json!({"key": key, "url": url})),
                Ok(None) => {}
                Err(reason) => problem = Some(reason),
            }
        }
        match problem {
            Some(reason) if found.is_empty() => Err(reason),
            _ => Ok(json!(found)),
        }
    })
    .await
}

async fn history(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, HISTORY).await.map_err(|_| "The history could not be read")?;
    Ok(shared::list(&store["videos"]).iter().filter(|video| video_id(&watch_page(ui::text(video, "id"))).is_some()).cloned().collect())
}

async fn change_history(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, HISTORY, move |store| {
        let mut videos = shared::list(&store["videos"]).to_vec();
        change(&mut videos);
        videos.truncate(MOST);
        *store = json!({"videos": videos});
        Ok(())
    })
    .await?;
    Ok(())
}

/// Puts the video on top of the history. The title is looked up once; without it the link is shown.
async fn remember(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let known = history(ctx).await?;
    if known.first().is_some_and(|video| video["id"] == id) {
        return Ok(());
    }
    let title = match known.iter().find(|video| video["id"] == id) {
        Some(video) => shared::show(&video["title"]),
        None => {
            let mut address = Url::parse("https://www.youtube.com/oembed").map_err(|_| "Invalid address")?;
            address.query_pairs_mut().append_pair("url", &watch_page(id)).append_pair("format", "json");
            let answer = web::Request::get(address).timeout(6).json().await.unwrap_or_default();
            shared::show(&answer["title"])
        }
    };
    let title = if title.is_empty() { watch_page(id) } else { title };
    let entry = json!({"id": id, "title": title});
    change_history(ctx, move |videos| {
        videos.retain(|video| video["id"] != entry["id"]);
        videos.insert(0, entry);
    })
    .await
}

async fn clipboard_link(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.ok()?;
    let text = reply.as_str().or_else(|| reply["text"].as_str())?;
    video_id(text).map(|_| text.trim().to_owned())
}

fn menu(view: &mut ui::View, selected: &str) -> Value {
    let options = shared::options(&[("thumbnails", "Thumbnails"), ("history", "History")]);
    shared::menu(view, "View", selected, "set", json!({"$": "mode", "q": ""}), &options)
}

async fn draw_history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut view = ui::View::default();
    let menu = menu(&mut view, "history");
    let videos = match history(ctx).await {
        Ok(videos) => videos,
        Err(reason) => {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            return Ok(shared::notice(state, view, "History not available", &reason, &[refresh], Some(menu)));
        }
    };
    let search = query(state);
    let found: Vec<&Value> = videos.iter().filter(|video| shared::matches(&search, &[ui::text(video, "title"), ui::text(video, "id")])).collect();
    if found.is_empty() {
        let text = if videos.is_empty() { "Videos you look up appear here." } else { "No earlier video has that in its title." };
        return Ok(shared::notice(state, view, "Nothing in the history", text, &[], Some(menu)));
    }
    let mut tiles = vec![];
    for video in found {
        let (id, title) = (ui::text(video, "id"), shared::show(&video["title"]));
        let page = watch_page(id);
        let actions = [
            view.action("Show Thumbnails", "set", json!({"mode": "thumbnails", "q": page})),
            view.action("Open Video", "open", page.as_str()),
            view.action("Copy Video URL", "copy", page.as_str()),
            view.action("Remove from History", "remove", id),
            view.action("Clear History", "clear", Value::Null),
        ];
        tiles.push(shared::tile(id, &title, "", &format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"), "🎬", &actions));
    }
    let root = ui::node("Grid", json!({"columns": 4, "searchBarAccessory": menu, "searchBarPlaceholder": "Search the history"}), tiles);
    Ok(shared::finish(state, view, TITLE, root))
}

async fn draw(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    if top(state)["mode"] == "history" {
        return draw_history(ctx, state).await;
    }
    let mut view = ui::View::default();
    let menu = menu(&mut view, "thumbnails");
    let paste = view.action("Paste URL from Clipboard", "clipboard", Value::Null);
    let text = query(state);
    let Some(id) = video_id(&text) else {
        let title = if text.is_empty() { "Paste the link of a YouTube video" } else { "That is not the link of a YouTube video" };
        let hint = "For example https://www.youtube.com/watch?v=… or https://youtu.be/…";
        return Ok(shared::notice(state, view, title, hint, &[paste], Some(menu)));
    };
    let found = match sizes(&id, fresh).await {
        Ok(found) => found,
        Err(reason) => {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            return Ok(shared::notice(state, view, "The thumbnails could not be loaded", &reason, &[refresh, paste], Some(menu)));
        }
    };
    if shared::list(&found).is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let text = "The video may be private or deleted, or the link is not complete.";
        return Ok(shared::notice(state, view, "This video has no thumbnail", text, &[refresh, paste], Some(menu)));
    }
    let page = watch_page(&id);
    let mut tiles = vec![];
    for size in shared::list(&found) {
        let (key, url) = (ui::text(size, "key"), ui::text(size, "url"));
        let Some((_, title, _, pixels)) = SIZES.iter().find(|known| known.0 == key) else { continue };
        let actions = [
            view.action("Download Image", "download", json!({"url": url, "name": format!("{id}-{key}")})),
            view.action("Copy Image URL", "copy", url),
            view.action("Open Image in Browser", "open", url),
            view.action("Open Video", "open", page.as_str()),
            paste.clone(),
        ];
        tiles.push(shared::tile(key, title, pixels, url, "🎬", &actions));
    }
    let saved = remember(ctx, &id).await;
    let root = ui::node("Grid", json!({"columns": 3, "searchBarAccessory": menu, "searchBarPlaceholder": "Link of a YouTube video"}), tiles);
    let reply = shared::finish(state, view, TITLE, root);
    Ok(if saved.is_ok() { reply } else { shared::warn(reply, "The history could not be saved") })
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let link = if op == "extension:run-command" { clipboard_link(ctx).await.unwrap_or_default() } else { String::new() };
    let root = json!({"mode": "thumbnails", "q": link});
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => match verb.as_str() {
            "download" => {
                let bytes = shared::fetch_picture(ui::text(&data, "url")).await?;
                let format = shared::sniff(&bytes).unwrap_or("jpg");
                let path = shared::save(&shared::preference(payload, "downloadLocation"), ui::text(&data, "name"), format, bytes).await?;
                return Ok(ui::toast("Thumbnail saved", &path.to_string_lossy(), true));
            }
            "clipboard" => {
                let link = clipboard_link(ctx).await.ok_or("The clipboard has no link of a YouTube video")?;
                change_top(state, &json!({"mode": "thumbnails", "q": link}));
                false
            }
            "remove" => {
                change_history(ctx, move |videos| videos.retain(|video| video["id"] != data)).await?;
                false
            }
            "clear" => {
                if !shared::confirm(ctx, "Clear the history?", "The list of videos you looked up is deleted.", "Clear").await? {
                    return Ok(sdk::unchanged());
                }
                change_history(ctx, Vec::clear).await?;
                false
            }
            _ => false,
        },
    };
    draw(ctx, state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::video_id;

    #[test]
    fn the_id_is_found_in_every_kind_of_link() {
        for link in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=10s",
            "https://www.youtube.com/watch?list=x&v=dQw4w9WgXcQ",
            "youtube.com/watch?v=dQw4w9WgXcQ",
            " https://youtu.be/dQw4w9WgXcQ?si=abc ",
            "https://m.youtube.com/shorts/dQw4w9WgXcQ",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/live/dQw4w9WgXcQ?feature=share",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
        ] {
            assert_eq!(video_id(link).as_deref(), Some("dQw4w9WgXcQ"), "{link}");
        }
        for other in [
            "",
            "dQw4w9WgXcQ",
            "https://vimeo.com/123",
            "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/watch?v=../../../etc",
            "https://www.youtube.com/@channel",
            "file:///youtu.be/dQw4w9WgXcQ",
            "привет 🎬",
        ] {
            assert_eq!(video_id(other), None, "{other}");
        }
    }
}
