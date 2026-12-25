//! Pixabay: search free photos and videos, look at one, save or copy it.
use crate::{
    net,
    shared::{self, account_key, blocking, cached, int, pages, query, show, thousands, top, wanted, Step},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://pixabay.com/api/";
const KEY_PAGE: &str = "https://pixabay.com/api/docs/";
const LARGEST_VIDEO: usize = 1024 * 1024 * 1024;

fn page_size(raw: &str) -> i64 {
    raw.trim().parse::<i64>().unwrap_or(50).clamp(3, 200)
}

/// 1234 becomes "1.2K".
fn compact(number: i64) -> String {
    let short = |divisor: i64, unit: &str| {
        let tenths = number / (divisor / 10);
        if tenths % 10 == 0 { format!("{}{unit}", tenths / 10) } else { format!("{}.{}{unit}", tenths / 10, tenths % 10) }
    };
    match number {
        1_000_000.. => short(1_000_000, "M"),
        1_000..=999_999 => short(1_000, "K"),
        _ => number.max(0).to_string(),
    }
}

fn words(hit: &Value) -> Vec<String> {
    show(&hit["tags"]).split(',').map(|tag| tag.trim().to_owned()).filter(|tag| !tag.is_empty()).collect()
}

/// "sunset - 12345"
fn name(hit: &Value) -> String {
    let id = int(&hit["id"]).unwrap_or_default();
    words(hit).first().map_or_else(|| format!("pixabay - {id}"), |tag| format!("{tag} - {id}"))
}

struct Search<'a> {
    key: &'a str,
    videos: bool,
    query: &'a str,
    kind: &'a str,
    safe: bool,
    size: i64,
}

impl Search<'_> {
    async fn load(&self, page: i64, fresh: bool) -> Result<Value, String> {
        let mut url = Url::parse(if self.videos { "https://pixabay.com/api/videos/" } else { API }).map_err(|_| "Invalid address")?;
        url.query_pairs_mut()
            // The service takes at most 100 characters.
            .append_pair("q", &self.query.chars().take(100).collect::<String>())
            .append_pair(if self.videos { "video_type" } else { "image_type" }, self.kind)
            .append_pair("safesearch", if self.safe { "true" } else { "false" })
            .append_pair("per_page", &self.size.to_string())
            .append_pair("page", &page.to_string());
        let place = account_key(self.key, url.as_str());
        url.query_pairs_mut().append_pair("key", self.key);
        let data = cached(&place, fresh, async {
            let reply = web::Request::get(url).send().await?;
            if reply.status == 400 {
                let said = ui::clean_line(&reply.text(), 200);
                return Err(if said.to_lowercase().contains("api key") {
                    "Pixabay did not accept the API key. Check it in the extension settings.".into()
                } else if said.is_empty() {
                    "Pixabay did not accept the search".into()
                } else {
                    format!("Pixabay did not accept the search: {said}")
                });
            }
            reply.success()?.json()
        })
        .await?;
        let hits = data["hits"].as_array().ok_or("Pixabay sent an answer Tezbar could not read")?;
        let total = int(&data["totalHits"]).unwrap_or_default();
        Ok(json!({"rows": hits, "more": !hits.is_empty() && page * self.size < total}))
    }
}

/// The still picture of a video.
fn still(hit: &Value) -> String {
    ["small", "tiny", "medium", "large"].iter().map(|size| shared::picture(&hit["videos"][*size]["thumbnail"])).find(|link| !link.is_empty()).unwrap_or_default()
}

async fn draw_list(payload: &Value, state: &mut Value, videos: bool, fresh: bool) -> CoreResult {
    let kind = ui::text(&top(state), "kind").to_owned();
    let title = if videos { "Search Videos" } else { "Search Images" };
    let Some(key) = shared::key(payload, "apikey") else {
        let text = "Pixabay needs a free API key. Copy yours from its API page into the extension settings.";
        return Ok(shared::needs_key(state, "Add your Pixabay API key", text, KEY_PAGE));
    };
    let mut view = ui::View::default();
    let kinds: &[(&str, &str)] = if videos {
        &[("all", "All"), ("film", "Film"), ("animation", "Animation")]
    } else {
        &[("all", "All"), ("photo", "Photo"), ("illustration", "Illustration"), ("vector", "Vector")]
    };
    let menu = shared::menu(&mut view, "Type", &kind, "set", json!({"$": "kind", "pages": 1}), &shared::options(kinds));
    let text = query(state);
    if text.is_empty() {
        let hint = if videos { "Type what the video should show." } else { "Type what the picture should show." };
        return Ok(shared::notice(state, view, "Search Pixabay", hint, &[], Some(menu)));
    }
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let size = page_size(&shared::preference(payload, "resultsPerPage"));
    let search = Search { key: &key, videos, query: &text, kind: &kind, safe: shared::checked(payload, "safeSearch"), size };
    let result = match pages(wanted(state), |page| search.load(page, fresh)).await {
        Ok(result) => result,
        Err(reason) => {
            let mut actions = vec![refresh];
            if reason.contains("settings") {
                actions.insert(0, view.action("Open Settings", "settings", Value::Null));
            }
            return Ok(shared::notice(state, view, "The search did not work", &reason, &actions, Some(menu)));
        }
    };
    if result.rows.is_empty() {
        return Ok(shared::notice(state, view, "Nothing found", "Try other words or another type.", &[refresh], Some(menu)));
    }
    let mut tiles = vec![];
    for hit in &result.rows {
        let Some(id) = int(&hit["id"]) else { continue };
        let page = ui::text(hit, "pageURL");
        let number = |field: &str| compact(int(&hit[field]).unwrap_or_default());
        let title = format!("♥ {}  ⬇ {}  👁 {}", number("likes"), number("downloads"), number("views"));
        let mut actions = vec![
            view.action(if videos { "Show Video" } else { "Show Image" }, "push", json!({"hit": hit})),
            view.action("Open in Browser", "open", page),
        ];
        if !videos {
            actions.push(view.action("Copy Image", "image", hit.clone()));
        }
        actions.push(refresh.clone());
        let image = if videos { still(hit) } else { shared::picture(&hit["previewURL"]) };
        tiles.push(shared::tile(&id.to_string(), &title, &words(hit).join(", "), &image, if videos { "🎬" } else { "🖼️" }, &actions));
    }
    let root = ui::node("Grid", json!({"columns": 5, "searchBarAccessory": menu, "searchBarPlaceholder": title}), tiles);
    let mut reply = shared::finish(state, view, title, root);
    result.attach(state, &mut reply);
    Ok(reply)
}

fn draw_hit(state: &mut Value, hit: &Value, videos: bool) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open in Browser", "open", ui::text(hit, "pageURL"))];
    let pixels = |value: &Value, width: &str, height: &str| match (int(&value[width]), int(&value[height])) {
        (Some(width), Some(height)) if width > 0 && height > 0 => format!("{width} × {height}"),
        _ => String::new(),
    };
    let (image, size) = if videos {
        for (key, title) in [("large", "Large"), ("medium", "Medium"), ("small", "Small"), ("tiny", "Tiny")] {
            let video = &hit["videos"][key];
            let url = ui::text(video, "url");
            if url.is_empty() {
                continue;
            }
            let label = format!("Download {title} ({})", pixels(video, "width", "height"));
            actions.push(view.action(&label, "video", json!({"url": url, "name": format!("{} - {key}", name(hit))})));
        }
        (still(hit), String::new())
    } else {
        actions.insert(0, view.action("Download Image", "download", hit.clone()));
        actions.push(view.action("Copy Image", "image", hit.clone()));
        (shared::picture(&hit["largeImageURL"]), pixels(hit, "imageWidth", "imageHeight"))
    };
    let number = |field: &str| int(&hit[field]).map(thousands).unwrap_or_default();
    let seconds = int(&hit["duration"]).filter(|_| videos).map(|s| format!("{s} s")).unwrap_or_default();
    let mut facts = shared::labels("Detail", &[("Author", show(&hit["user"])), ("Size", size), ("Duration", seconds)]);
    facts.extend(shared::tags("Detail", "Tags", &words(hit)));
    facts.extend(shared::labels("Detail", &[
        ("Likes", number("likes")),
        ("Downloads", number("downloads")),
        ("Views", number("views")),
        ("Comments", number("comments")),
        ("License", "Pixabay Content License".into()),
    ]));
    let markdown = if image.is_empty() { "There is no preview.".to_owned() } else { format!("![]({image})") };
    let title = words(hit).first().cloned().unwrap_or_else(|| "Pixabay".into());
    shared::finish(state, view, &title, shared::detail(&markdown, facts, &actions))
}

/// Tells where the file is and shows it when the settings ask for that.
async fn saved(ctx: &ExtensionContext, payload: &Value, path: &std::path::Path) -> CoreResult {
    if shared::checked(payload, "showinfinder") {
        shared::reveal(ctx, path).await?;
    }
    Ok(ui::toast("Saved", &path.to_string_lossy(), true))
}

async fn save_video(payload: &Value, url: &str, name: &str) -> Result<std::path::PathBuf, String> {
    let folder = shared::preference(payload, "downloadFolder");
    let (folder, temp) = blocking(move || {
        let folder = shared::save_folder(&folder)?;
        let temp = tempfile::NamedTempFile::new_in(&folder).map_err(|e| format!("Could not save the file: {e}"))?;
        Ok((folder, temp.into_temp_path()))
    })
    .await?;
    net::download(web::Request::get(url).limit(LARGEST_VIDEO).timeout(270), &temp).await?;
    let stem = shared::safe_stem(name);
    blocking(move || shared::place(temp, &folder, &stem, "mp4")).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let videos = command == "searchvideos";
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": "", "kind": "all"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => match verb.as_str() {
            "video" => {
                let path = save_video(payload, ui::text(&data, "url"), ui::text(&data, "name")).await?;
                return saved(ctx, payload, &path).await;
            }
            "download" | "image" => {
                let bytes = shared::fetch_picture(ui::text(&data, "largeImageURL")).await?;
                if verb == "image" {
                    shared::copy_picture(ctx, &name(&data), bytes, false).await?;
                    return Ok(ui::hud("Image copied"));
                }
                let format = shared::sniff(&bytes).unwrap_or("jpg");
                let path = shared::save(&shared::preference(payload, "downloadFolder"), &name(&data), format, bytes).await?;
                return saved(ctx, payload, &path).await;
            }
            _ => false,
        },
    };
    let screen = top(state);
    if screen["hit"].is_object() {
        return Ok(draw_hit(state, &screen["hit"], videos));
    }
    draw_list(payload, state, videos, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_settings_and_the_service_are_bounded() {
        assert_eq!([page_size("50"), page_size("1"), page_size("9999"), page_size("abc"), page_size("")], [50, 3, 200, 50, 50]);
        assert_eq!([compact(0), compact(-4), compact(999), compact(1000), compact(1290), compact(4_560_000)], ["0", "0", "999", "1K", "1.2K", "4.5M"]);
    }

    #[test]
    fn files_are_named_after_the_first_tag() {
        assert_eq!(name(&json!({"id": 7, "tags": "закат, sea"})), "закат - 7");
        assert_eq!(name(&json!({"id": 7, "tags": ""})), "pixabay - 7");
        assert_eq!(name(&json!(null)), "pixabay - 0");
    }
}
