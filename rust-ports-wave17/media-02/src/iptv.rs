//! IPTV: the channel lists of the iptv-org project, by category.
use crate::shared::{self, cached, change_top, chosen, list, query, show, top, wanted, Step};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LISTS: &str = "https://iptv-org.github.io/iptv/categories";
const PAGE: usize = 100;
const MOST_CHANNELS: usize = 20_000;
const CATEGORIES: [(&str, &str); 29] = [
    ("auto", "Auto"),
    ("animation", "Animation"),
    ("business", "Business"),
    ("classic", "Classic"),
    ("comedy", "Comedy"),
    ("cooking", "Cooking"),
    ("culture", "Culture"),
    ("documentary", "Documentary"),
    ("education", "Education"),
    ("entertainment", "Entertainment"),
    ("family", "Family"),
    ("general", "General"),
    ("kids", "Kids"),
    ("legislative", "Legislative"),
    ("lifestyle", "Lifestyle"),
    ("movies", "Movies"),
    ("music", "Music"),
    ("news", "News"),
    ("outdoor", "Outdoor"),
    ("relax", "Relax"),
    ("religious", "Religious"),
    ("series", "Series"),
    ("science", "Science"),
    ("shop", "Shop"),
    ("sports", "Sports"),
    ("travel", "Travel"),
    ("weather", "Weather"),
    ("xxx", "XXX"),
    ("undefined", "Undefined"),
];

/// The value of `key="..."` in an `#EXTINF` line.
fn attribute<'a>(info: &'a str, key: &str) -> &'a str {
    let start = format!(" {key}=\"");
    info.split_once(&start).and_then(|(_, rest)| rest.split_once('"')).map_or("", |(value, _)| value)
}

/// The channel name: what follows the first comma outside of quotes.
fn name(info: &str) -> &str {
    let mut quoted = false;
    for (at, c) in info.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => return info[at + 1..].trim(),
            _ => {}
        }
    }
    ""
}

/// "3Cat Exclusiu (1080p) [Geo-blocked]" becomes ("3Cat Exclusiu", "1080p").
fn title(name: &str) -> (String, String) {
    static REMARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([^)]*)\)|\[[^\]]*\]").expect("a valid pattern"));
    let first = REMARK.captures_iter(name).find_map(|found| found.get(1)).map(|text| text.as_str());
    let resolution = first.filter(|text| text.starts_with(|c: char| c.is_ascii_digit())).unwrap_or("360p");
    let kept = REMARK.replace_all(name, "").replacen('.', " ", 1);
    (shared::line(&kept), shared::line(resolution))
}

/// The flag for an id such as "2GB.au@SD": the country is the end of the part before "@".
fn flag(id: &str) -> String {
    let country = id.split('@').next().unwrap_or_default().rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    let country = if country == "uk" { "gb" } else { country.as_str() };
    if country.len() != 2 || !id.contains('.') || !country.bytes().all(|b| b.is_ascii_lowercase()) {
        return String::new();
    }
    country.bytes().filter_map(|b| char::from_u32(0x1F1E6 + u32::from(b - b'a'))).collect()
}

fn channels(playlist: &str) -> Vec<Value> {
    let (mut out, mut info) = (vec![], None);
    for line in playlist.lines().map(str::trim) {
        if let Some(text) = line.strip_prefix("#EXTINF:") {
            info = Some(text);
        } else if !line.is_empty() && !line.starts_with('#') {
            let Some(text) = info.take() else { continue };
            // Addresses a browser cannot open, such as rtmp://, stay out.
            let Some(url) = web::safe_link(line) else { continue };
            let id = shared::line(attribute(text, "tvg-id"));
            let (title, resolution) = title(name(text));
            let shown = [title.as_str(), id.as_str(), "Unnamed channel"].into_iter().find(|text| !text.is_empty());
            out.push(json!({
                "title": shown,
                "languages": shared::line(attribute(text, "tvg-language")).split(';').collect::<Vec<_>>().join(", "),
                "logo": shared::picture(attribute(text, "tvg-logo")),
                "flag": flag(&id),
                "id": id,
                "resolution": resolution,
                "url": url,
            }));
            if out.len() >= MOST_CHANNELS {
                break;
            }
        }
    }
    out
}

async fn load(category: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{LISTS}/{category}.m3u");
    cached(&url, fresh, async {
        let text = web::Request::get(&url).limit(12 * 1024 * 1024).timeout(18).send().await?.success()?.text();
        if !text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U") {
            return Err("iptv-org sent something that is not a channel list".into());
        }
        Ok(Value::Array(channels(&text)))
    })
    .await
}

async fn draw(state: &mut Value, fresh: bool) -> CoreResult {
    let (search, category) = (query(state), show(&top(state)["category"]));
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Category", &category, "category", Value::Null, &CATEGORIES);
    let all = match load(&category, fresh).await {
        Ok(all) => all,
        Err(reason) => return Ok(shared::failed(state, view, "The channels could not be loaded", &reason, Some(menu))),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let found: Vec<&Value> = list(&all)
        .iter()
        .filter(|channel| shared::matches(&search, &[ui::text(channel, "title"), ui::text(channel, "languages"), ui::text(channel, "id")]))
        .collect();
    if found.is_empty() {
        let text = if search.is_empty() { "This category has no channels at the moment." } else { "Try another word or another category." };
        return Ok(shared::notice(state, view, "No channels found", text, &[refresh], Some(menu)));
    }
    let most = found.len().div_ceil(PAGE);
    let pages = usize::try_from(wanted(state)).unwrap_or(1).clamp(1, most.min(50));
    let mut rows = vec![];
    for (index, channel) in found.iter().take(pages * PAGE).enumerate() {
        let url = ui::text(channel, "url");
        let mut actions = view.link_actions("Open in Browser", "Copy m3u8 URL", url);
        actions.push(refresh.clone());
        let facts = [ui::text(channel, "id").to_owned(), ui::text(channel, "resolution").to_owned(), ui::text(channel, "flag").to_owned()];
        let logo = ui::text(channel, "logo");
        let icon = if logo.is_empty() { "📺" } else { logo };
        rows.push(shared::row(&index.to_string(), ui::text(channel, "title"), ui::text(channel, "languages"), icon, &facts, &actions));
    }
    let heading = shared::count(found.len(), "channel");
    let props = json!({"searchBarAccessory": menu, "searchBarPlaceholder": "Search channels", "pagination": {"hasMore": pages < most.min(50)}});
    change_top(state, &json!({"pages": pages}));
    Ok(shared::finish(state, view, "IPTV", ui::node("List", props, vec![ui::section(&heading, rows)])))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let known = |name: &str| CATEGORIES.iter().map(|(value, _)| *value).find(|value| *value == name);
    let start = if op == "extension:run-command" {
        let saved = sdk::read_store(ctx, "settings").await.unwrap_or_default();
        known(ui::text(&saved, "category")).unwrap_or("auto")
    } else {
        "auto"
    };
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": "", "category": start, "pages": 1})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(_, _) => {
            if let Some(category) = chosen(payload).as_deref().and_then(known) {
                change_top(state, &json!({"category": category, "pages": 1}));
                shared::remember(ctx, "settings", "category", json!(category)).await?;
            }
            false
        }
    };
    draw(state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playlist_becomes_channels() {
        let playlist = "#EXTM3U x-tvg-url=\"x\"\r\n#EXTINF:-1 tvg-id=\"Hromadske.ua@SD\" tvg-logo=\"https://a.b/l.png\" tvg-language=\"Ukrainian;Russian\" group-title=\"News, Public\",Громадське, ТВ (1080p) [Not 24/7]\r\n#EXTVLCOPT:http-referrer=x\r\nhttp://a.b/1.m3u8\r\n\
            #EXTINF:-1,Bad\r\nrtmp://a.b/x\r\nhttps://a.b/orphan\r\n#EXTINF:-1 tvg-id=\"\",\r\nhttps://a.b/2";
        let found = channels(playlist);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0],
            json!({"title": "Громадське, ТВ", "languages": "Ukrainian, Russian", "logo": "https://a.b/l.png", "flag": "🇺🇦",
                "id": "Hromadske.ua@SD", "resolution": "1080p", "url": "http://a.b/1.m3u8"})
        );
        assert_eq!((&found[1]["title"], &found[1]["resolution"], &found[1]["flag"]), (&json!("Unnamed channel"), &json!("360p"), &json!("")));
    }

    #[test]
    fn titles_lose_their_remarks() {
        let read = |name| {
            let (title, resolution) = title(name);
            format!("{title}|{resolution}")
        };
        assert_eq!(read("A.B.C (News) (720p)"), "A B.C|360p");
        assert_eq!(read("Канал (576i) [Geo"), "Канал [Geo|576i");
        assert_eq!(read(""), "|360p");
        assert_eq!(read(")(]["), ")(][|360p");
    }

    #[test]
    fn flags_come_from_the_id() {
        assert_eq!([flag("2GB.au@SD"), flag("BBCOne.uk"), flag("A.B.kz")], ["🇦🇺", "🇬🇧", "🇰🇿"]);
        assert_eq!([flag(""), flag("au"), flag("X.int"), flag("X.ю")], ["", "", "", ""]);
    }
}
