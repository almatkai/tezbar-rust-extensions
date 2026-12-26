//! Where a title can be watched, from JustWatch, and which video somebody means on YouTube. Both
//! work without a key.
use super::apps::{video_id, Installed};
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

const STORE: &str = "titles";
/// Answers are kept for a day, so JustWatch is asked rarely.
const KEEP: i64 = 24 * 60 * 60;
const QUERY: &str = "query GetSearchTitles($searchTitlesFilter: TitleFilter!, $country: Country!, $language: Language!, $first: Int!, $filter: OfferFilter!) { popularTitles(country: $country, filter: $searchTitlesFilter, first: $first, sortBy: POPULAR, sortRandomSeed: 0) { edges { node { content(country: $country, language: $language) { title } ... on MovieOrShowOrSeason { offers(country: $country, platform: WEB, filter: $filter) { monetizationType standardWebURL deeplinkURL(platform: TVOS) package { technicalName clearName } } } } } } }";

/// A title with the services that have it in one country.
#[derive(Debug, Clone, PartialEq)]
pub struct Title {
    pub name: String,
    pub offers: Vec<Offer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub url: String,
    /// The link of the service for an Apple TV. It usually starts to play.
    pub direct: Option<String>,
    kind: String,
    pub provider: String,
    pub service: String,
}

impl Offer {
    /// Whether watching costs nothing beyond a subscription.
    pub fn included(&self) -> bool {
        matches!(self.kind.as_str(), "FLATRATE" | "FREE" | "ADS")
    }

    /// Whether this is in the app that the user named: by the known apps, otherwise by name.
    pub fn is_in(&self, named: &str, installed: &Installed) -> bool {
        if let (Some(named), Some(app)) = (installed.find(named), installed.plays(&self.provider)) {
            return named.id == app.id;
        }
        let named = named.trim().to_lowercase();
        let service = self.service.to_lowercase();
        let bare: String = named.chars().filter(char::is_ascii_alphanumeric).collect();
        !named.is_empty() && (service.contains(&named) || (!service.is_empty() && named.contains(&service)) || (!bare.is_empty() && self.provider.contains(&bare)))
    }
}

impl Title {
    /// The best offer: in the named app, else an included one in an installed app, else any
    /// included one, else whatever there is.
    pub fn best(&self, installed: &Installed, named: Option<&str>) -> Option<&Offer> {
        let here = |offer: &&Offer| offer.included() && installed.plays(&offer.provider).is_some_and(|app| installed.has(app.id));
        named
            .and_then(|named| self.offers.iter().find(|offer| offer.is_in(named, installed)))
            .or_else(|| self.offers.iter().find(here))
            .or_else(|| self.offers.iter().find(|offer| offer.included()))
            .or_else(|| self.offers.first())
    }

    fn read(node: &Value) -> Option<Self> {
        let link = |value: &Value| value.as_str().map(str::trim).filter(|url| url.contains("://") && url.len() < 4000 && !url.chars().any(char::is_control)).map(str::to_owned);
        let offer = |offer: &Value| {
            let provider = ui::text(&offer["package"], "technicalName");
            let service = ui::clean_line(ui::text(&offer["package"], "clearName"), 100);
            Some(Offer {
                url: link(&offer["standardWebURL"])?,
                direct: link(&offer["deeplinkURL"]),
                kind: ui::text(offer, "monetizationType").to_owned(),
                provider: Some(provider).filter(|name| !name.is_empty())?.to_owned(),
                service: if service.is_empty() { ui::clean_line(provider, 100) } else { service },
            })
        };
        node.is_object().then(|| Self { name: ui::clean_line(ui::text(&node["content"], "title"), 200), offers: kit::array(&node["offers"]).iter().take(100).filter_map(offer).collect() })
    }
}

/// The first title that fits. Nothing when JustWatch knows none or cannot be asked: there are other
/// ways to play something.
pub async fn title(ctx: &ExtensionContext, query: &str, preference: &str) -> Option<Title> {
    let country = country(preference).await;
    let query = query.trim().to_lowercase();
    let key = format!("{country} {}", ui::bounded(&query, 300));
    let now = chrono::Utc::now().timestamp();
    let kept = kit::saved(ctx, STORE).await.unwrap_or_default();
    let fresh = kept[key.as_str()]["at"].as_i64().is_some_and(|at| (0..KEEP).contains(&now.saturating_sub(at)));
    let node = if fresh { kept[key.as_str()]["node"].clone() } else { ask(&query, &country).await? };
    if !fresh {
        let entry = json!({"at": now, "node": node});
        // The answer is good even when it cannot be kept.
        let _ = kit::change(ctx, STORE, move |store| {
            if let Some(store) = store.as_object_mut() {
                store.retain(|_, entry| entry["at"].as_i64().is_some_and(|at| (0..KEEP).contains(&now.saturating_sub(at))));
                if store.len() >= 50 {
                    store.clear();
                }
                store.insert(key, entry);
            }
            Ok(())
        })
        .await;
    }
    let title = Title::read(&node)?;
    Some(if title.name.is_empty() { Title { name: query, ..title } } else { title })
}

async fn ask(query: &str, country: &str) -> Option<Value> {
    let body = json!({
        "operationName": "GetSearchTitles",
        "variables": {"first": 1, "searchTitlesFilter": {"searchQuery": query}, "country": country, "language": "en", "filter": {"bestOnly": true}},
        "query": QUERY,
    });
    let reply = web::Request::post("https://apis.justwatch.com/graphql", body).send().await.ok().filter(web::Reply::ok)?;
    let answer = reply.json().ok()?;
    let edges = answer["data"]["popularTitles"]["edges"].as_array()?;
    Some(edges.first().map_or(Value::Null, |edge| edge["node"].clone()))
}

fn code(text: &str) -> Option<String> {
    let code = text.trim().to_uppercase();
    (code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase())).then_some(code)
}

/// The country of the setting, else the region of this computer, else the United States.
async fn country(preference: &str) -> String {
    match code(preference) {
        Some(code) => code,
        None => region().await.as_deref().and_then(code).unwrap_or_else(|| "US".into()),
    }
}

#[cfg(feature = "fixture-network")]
async fn region() -> Option<String> {
    None
}

#[cfg(all(windows, not(feature = "fixture-network")))]
async fn region() -> Option<String> {
    let mut name = [0u16; 16];
    // SAFETY: the buffer is as long as the given number says and lives through the call.
    let length = unsafe { windows_sys::Win32::Globalization::GetUserDefaultGeoName(name.as_mut_ptr(), 16) };
    // The length counts the zero at the end.
    String::from_utf16(name.get(..usize::try_from(length).ok()?.checked_sub(1)?)?).ok()
}

#[cfg(all(target_os = "macos", not(feature = "fixture-network")))]
async fn region() -> Option<String> {
    let mut command = tokio::process::Command::new("/usr/bin/defaults");
    command.args(["read", "-g", "AppleLocale"]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(3), command.output()).await.ok()?.ok()?;
    // "en_AU@currency=AUD" is Australia.
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.trim().split('_').nth(1).and_then(|rest| rest.get(..2)).map(str::to_owned)
}

async fn page(url: String) -> Option<String> {
    let request = web::Request::get(url)
        .header("User-Agent", "Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15 Safari/605.1.15")
        .header("Accept-Language", "en")
        // Without this answer about cookies, visitors from Europe get a question instead of the page.
        .header("Cookie", "SOCS=CAI")
        .limit(12 * 1024 * 1024);
    request.send().await.ok().filter(web::Reply::ok).map(|reply| reply.text())
}

/// The first value after `mark` that has the right form.
fn first<'a>(text: &'a str, mark: &str, right: impl Fn(&str) -> bool) -> Option<&'a str> {
    text.split(mark).skip(1).filter_map(|rest| rest.split_once('"')).map(|(value, _)| value).find(|value| right(value))
}

fn search(query: &str, only: &str) -> String {
    let query: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    format!("https://www.youtube.com/results?search_query={query}{only}")
}

/// The first video that YouTube finds.
pub async fn top_video(query: &str) -> Option<String> {
    first(&page(search(query, "")).await?, "\"videoId\":\"", video_id).map(str::to_owned)
}

/// The newest video of the channel that fits best. Shorts are on another page.
pub async fn latest_video(channel: &str) -> Option<String> {
    let results = page(search(channel, "&sp=EgIQAg%253D%253D")).await?;
    let channel = first(&results, "\"channelId\":\"", |id| id.len() == 24 && id.starts_with("UC") && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))?;
    let videos = page(format!("https://www.youtube.com/channel/{channel}/videos")).await?;
    first(&videos, "\"videoId\":\"", video_id).map(str::to_owned)
}

/// “Title” by Channel.
pub async fn describe(id: &str) -> String {
    let url = format!("https://www.youtube.com/oembed?format=json&url=https://www.youtube.com/watch?v={id}");
    let answer = web::Request::get(url).json().await.unwrap_or_default();
    let (title, author) = (ui::clean_line(ui::text(&answer, "title"), 200), ui::clean_line(ui::text(&answer, "author_name"), 100));
    match (title.is_empty(), author.is_empty()) {
        (true, _) => "the video".into(),
        (_, true) => format!("“{title}”"),
        _ => format!("“{title}” by {author}"),
    }
}

/// The channel in "the latest Will Tennyson video", "newest upload from MKBHD". Both a word for
/// new and "video" or "upload" are needed, so that "New Girl" stays a show.
pub fn channel(title: &str) -> Option<String> {
    let spaced = title.replace("'s ", " ").replace("’s ", " ").replace("most recent", "newest");
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let any = |all: &[&str], word: &str| all.contains(&word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase().as_str());
    const KIND: &[&str] = &["video", "upload"];
    const NEW: &[&str] = &["latest", "newest", "new", "last"];
    if !words.iter().any(|word| any(KIND, word)) || !words.iter().any(|word| any(NEW, word)) {
        return None;
    }
    let mut rest: Vec<&str> = words.into_iter().filter(|word| !any(KIND, word) && !any(NEW, word) && !any(&["the", "youtube"], word)).collect();
    if rest.first().is_some_and(|word| any(&["from", "by", "of"], word)) {
        rest.remove(0);
    }
    Some(rest.join(" ")).filter(|channel| !channel.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(provider: &str, service: &str, kind: &str) -> Value {
        json!({"monetizationType": kind, "standardWebURL": format!("https://{provider}.example/a"), "deeplinkURL": null, "package": {"technicalName": provider, "clearName": service}})
    }

    #[test]
    fn channels_are_heard() {
        for (title, name) in [
            ("the latest Will Tennyson video", "Will Tennyson"), ("Will Tennyson's newest upload", "Will Tennyson"), ("most recent video from MKBHD", "MKBHD"),
            ("newest YouTube video by Канал 🙂", "Канал 🙂"),
        ] {
            assert_eq!(channel(title).as_deref(), Some(name), "{title}");
        }
        for title in ["New Girl", "video", "the latest video", "", "The Last of Us", "Videodrome new"] {
            assert_eq!(channel(title), None, "{title}");
        }
    }

    #[test]
    fn the_best_offer() {
        let title = Title::read(&json!({"content": {"title": "Дюна"}, "offers": [
            offer("itunes", "Apple TV Store", "BUY"), offer("hulu", "Hulu", "FLATRATE"), offer("amazonprime", "Amazon Prime Video", "FLATRATE"), offer("kino", "Kino+", "ADS"), {"standardWebURL": "javascript"}, 7,
        ]})).unwrap();
        let here = Installed::from_pairs(vec![("com.amazon.aiv.AIVApp".into(), "Prime Video".into())]);
        let best = |installed: &Installed, named| title.best(installed, named).map(|offer| offer.provider.clone());
        assert_eq!(title.offers.len(), 4);
        assert_eq!(best(&here, None).as_deref(), Some("amazonprime"));
        assert_eq!(best(&Installed::default(), None).as_deref(), Some("hulu"));
        assert_eq!(best(&here, Some("apple tv")).as_deref(), Some("itunes"));
        assert_eq!(best(&here, Some("KINO+")).as_deref(), Some("kino"));
        assert_eq!(best(&here, Some("netflix")).as_deref(), Some("amazonprime"));
        assert_eq!(Title { offers: vec![], ..title.clone() }.best(&here, None), None);
        assert_eq!(Title::read(&Value::Null), None);
    }

    #[test]
    fn ids_are_picked_from_a_page() {
        let page = r#"{"videoId":"short"},{"videoId":"abcdefghi-_"},{"videoId":"12345678901"}"#;
        assert_eq!(first(page, "\"videoId\":\"", video_id), Some("abcdefghi-_"));
        assert_eq!(first("nothing", "\"videoId\":\"", video_id), None);
        assert!(search("Дюна & co", "").ends_with("=%D0%94%D1%8E%D0%BD%D0%B0+%26+co"));
        assert_eq!((code(" au "), code("Australia"), code("Ru"), code("я")), (Some("AU".into()), None, Some("RU".into()), None));
    }
}
