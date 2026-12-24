//! Odesli: turns a link from one music service into a song.link address for all of them.
//!
//! Odesli closed its public conversion API (it answers PUBLIC_API_ACCESS_DEPRECATED). Its
//! website still takes a music link behind `song.link/`, so the smart link is built here and
//! Odesli resolves the song when somebody opens it.
use crate::shared::{self, Step};
use chrono::{Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "history";
const KEPT: usize = 100;

#[derive(Debug, PartialEq)]
struct Smart {
    link: String,
    service: &'static str,
    kind: &'static str,
}

fn service(host: &str) -> Option<&'static str> {
    const HOSTS: [(&str, &str); 21] = [
        ("spotify.com", "Spotify"),
        ("spotify.link", "Spotify"),
        ("music.apple.com", "Apple Music"),
        ("itunes.apple.com", "Apple Music"),
        ("music.youtube.com", "YouTube Music"),
        ("youtube.com", "YouTube"),
        ("youtu.be", "YouTube"),
        ("deezer.com", "Deezer"),
        ("deezer.page.link", "Deezer"),
        ("tidal.com", "TIDAL"),
        ("soundcloud.com", "SoundCloud"),
        ("bandcamp.com", "Bandcamp"),
        ("pandora.com", "Pandora"),
        ("pandora.app.link", "Pandora"),
        ("napster.com", "Napster"),
        ("audiomack.com", "Audiomack"),
        ("audius.co", "Audius"),
        ("anghami.com", "Anghami"),
        ("boomplay.com", "Boomplay"),
        ("spinrilla.com", "Spinrilla"),
        ("song.link", "Odesli"),
    ];
    let named = HOSTS.iter().find(|(known, _)| host == *known || host.ends_with(&format!(".{known}")));
    named.map(|(_, name)| *name).or_else(|| match host {
        "album.link" | "odesli.co" => Some("Odesli"),
        _ if host.starts_with("music.amazon.") => Some("Amazon Music"),
        _ if host.starts_with("music.yandex.") => Some("Yandex Music"),
        _ => None,
    })
}

const NO_SONG: &str = "That is not a link to a song or an album. Odesli cannot convert playlists, artists or profiles.";

fn plain(id: &str, length: usize) -> bool {
    id.len() == length && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn convert(raw: &str) -> Result<Smart, String> {
    let link = web::safe_link(raw).ok_or("That is not a web address")?;
    let mut url = Url::parse(&link).map_err(|_| "That is not a web address")?;
    let host = url.host_str().unwrap_or_default().trim_start_matches("www.").to_ascii_lowercase();
    let service = service(&host).ok_or("Odesli does not know that website. Use a link from a music service such as Spotify or Apple Music.")?;
    let segments: Vec<String> = url.path_segments().into_iter().flatten().filter(|s| !s.is_empty()).map(str::to_owned).collect();
    if service == "Odesli" {
        return if segments.is_empty() { Err(NO_SONG.into()) } else { Ok(Smart { link, service, kind: "link" }) };
    }
    let has = |names: &[&str]| segments.iter().take(3).any(|s| names.contains(&s.as_str()));
    let value = |key: &str| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    // On these two sites the first part of the path is a user name, which can be any word.
    let named = matches!(service, "SoundCloud" | "Bandcamp");
    let video = value("v").or_else(|| (host == "youtu.be").then(|| segments.first().cloned()).flatten());
    let wrong = !named && has(&["playlist", "playlists", "artist", "artists", "user", "users", "channel", "station", "search"]);
    // YouTube shows albums as playlists, so there a list is fine.
    let youtube = service.starts_with("YouTube");
    if (segments.is_empty() && host != "youtu.be")
        || (wrong && !youtube)
        || (youtube && video.is_none() && value("list").is_none())
    {
        return Err(NO_SONG.into());
    }
    let track = value("i").filter(|id| service == "Apple Music" && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    let after = |name: &str| segments.iter().position(|s| s == name).and_then(|at| segments.get(at + 1)).cloned();
    let spotify = after("track").filter(|id| service == "Spotify" && plain(id, 22));
    let short = if let Some(id) = spotify {
        Some(format!("https://song.link/s/{id}"))
    } else if let Some(id) = video.filter(|id| youtube && plain(id, 11)) {
        Some(format!("https://song.link/y/{id}"))
    } else {
        track.as_ref().map(|id| format!("https://song.link/i/{id}"))
    };
    let kind = if has(&["album", "albums"]) && track.is_none() || (youtube && short.is_none()) { "album" } else { "song" };
    // Who shared a link is nobody else's business.
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !key.starts_with("utm_") && !matches!(key.as_ref(), "si" | "feature" | "context" | "pp" | "fbclid" | "igshid"))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.set_fragment(None);
    url.set_query(None);
    if !kept.is_empty() {
        url.query_pairs_mut().extend_pairs(kept);
    }
    Ok(Smart { link: short.unwrap_or_else(|| format!("https://song.link/{url}")), service, kind })
}

/// The first web address in some text.
fn address(text: &str) -> Option<&str> {
    text.split_whitespace().take(2000).find(|word| word.starts_with("https://") || word.starts_with("http://"))
}

/// The argument, or a link that is selected, or one that is on the clipboard.
async fn source(ctx: &ExtensionContext, argument: &str) -> Result<String, String> {
    if !argument.is_empty() {
        let bare = !argument.contains("://") && argument.contains('.') && !argument.contains(char::is_whitespace);
        return Ok(if bare { format!("https://{argument}") } else { address(argument).unwrap_or(argument).to_owned() });
    }
    // No selection, or no way to read it, is not an error: the clipboard is next.
    for (method, params) in [("host.selection.read", json!({"kind": "text"})), ("host.clipboard.read", json!({"format": "text"}))] {
        let reply = ctx.host(method, params).await.unwrap_or_default();
        if let Some(link) = reply.as_str().and_then(address) {
            return Ok(link.to_owned());
        }
    }
    Err("No link found. Select or copy a song or album link, then try again.".into())
}

async fn index(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let original = source(ctx, ui::text(&payload["argumentValues"], "url").trim()).await?;
    let smart = convert(&original)?;
    ui::checked(sdk::copy(ctx, &smart.link).await?, "Tezbar could not write to the clipboard")?;
    let now = Utc::now().timestamp_millis();
    let entry = json!({
        "id": now.to_string(), "originalUrl": original, "odesliUrl": smart.link, "timestamp": now,
        "service": smart.service, "kind": smart.kind, "isFavorite": false,
    });
    // The link is on the clipboard already, so a full disk is no reason to report a failure.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        let mut items = shared::list(&store["items"]).to_vec();
        let known = items.iter().position(|item| item["originalUrl"] == entry["originalUrl"]).map(|at| items.remove(at));
        let mut entry = entry;
        entry["isFavorite"] = json!(known.is_some_and(|item| item["isFavorite"] == true));
        items.insert(0, entry);
        items.truncate(KEPT);
        store["items"] = json!(items);
        Ok(())
    })
    .await;
    Ok(sdk::no_view(&format!("Odesli link copied ({} {})", smart.service, smart.kind)))
}

fn ago(then: i64, now: i64) -> String {
    let minutes = (now - then) / 60_000;
    match minutes {
        ..=0 => "just now".into(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        1440..=10_079 => format!("{}d ago", minutes / 1440),
        _ => {
            let date = Utc.timestamp_millis_opt(then).single();
            date.map(|t| t.with_timezone(&Local).format("%-d %b %Y").to_string()).unwrap_or_default()
        }
    }
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let favorites = shared::top(state)["filter"] == "favorites";
    let mut view = ui::View::default();
    let selected = if favorites { "favorites" } else { "all" };
    let menu = shared::menu(&mut view, "Show", selected, "set", json!({"$": "filter"}), &[("all", "All"), ("favorites", "Favorites")]);
    let now = Utc::now().timestamp_millis();
    let mut rows = vec![];
    for item in shared::list(&store["items"]).iter().filter(|item| !favorites || item["isFavorite"] == true).take(KEPT) {
        let (id, smart, original) = (shared::id(&item["id"]), ui::text(item, "odesliUrl"), ui::text(item, "originalUrl"));
        let starred = item["isFavorite"] == true;
        let actions = [
            view.action("Copy Odesli Link", "copy", smart),
            view.action("Copy Original Link", "copy", original),
            view.action("Open in Browser", "open", smart),
            view.action(if starred { "Remove from Favorites" } else { "Add to Favorites" }, "star", id.as_str()),
            view.action("Delete", "delete", id.as_str()),
            view.action("Clear All History", "clear", Value::Null),
        ];
        let title = format!("{} {}", shared::show(&item["service"]), shared::show(&item["kind"]));
        let notes = [if starred { "★".to_owned() } else { String::new() }, ago(shared::int(&item["timestamp"]).unwrap_or_default(), now)];
        rows.push(shared::row(&id, &title, &shared::show(&item["originalUrl"]), "🎵", &notes, &actions));
    }
    if rows.is_empty() {
        let title = if favorites { "No favorites yet" } else { "No history yet" };
        return Ok(shared::notice(state, view, title, "Links you convert with Copy Odesli Link appear here", &[], Some(menu)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search history", "searchBarAccessory": menu}), rows);
    Ok(shared::finish(state, view, "Odesli History", root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "index" {
        return if op == "extension:run-command" { index(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    match shared::step(ctx, op, payload, state, json!({"filter": "all"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => {}
        Step::Verb(verb, data) => {
            let question = match verb.as_str() {
                "delete" => Some(("Delete this link from the history?", "Delete")),
                "clear" => Some(("Clear the whole history, including favorites?", "Clear")),
                _ => None,
            };
            if let Some((title, button)) = question {
                if !shared::confirm(ctx, title, "This cannot be undone.", button).await? {
                    return Ok(sdk::unchanged());
                }
            }
            sdk::update_store(ctx, STORE, move |store| {
                let Some(items) = store["items"].as_array_mut() else { return Ok(()) };
                match verb.as_str() {
                    "delete" => items.retain(|item| item["id"] != data),
                    "clear" => items.clear(),
                    _ => {
                        for item in items.iter_mut().filter(|item| item["id"] == data) {
                            item["isFavorite"] = json!(item["isFavorite"] != true);
                        }
                    }
                }
                Ok(())
            })
            .await?;
        }
    }
    history(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_songs_get_short_links() {
        for (from, to, kind) in [
            ("https://open.spotify.com/track/0Jcij1eWd5bDMU5iPbxe2i?si=abc", "https://song.link/s/0Jcij1eWd5bDMU5iPbxe2i", "song"),
            ("https://open.spotify.com/intl-de/track/0Jcij1eWd5bDMU5iPbxe2i", "https://song.link/s/0Jcij1eWd5bDMU5iPbxe2i", "song"),
            ("https://www.youtube.com/watch?v=l0q7MLPo-u8&list=x", "https://song.link/y/l0q7MLPo-u8", "song"),
            ("https://youtu.be/l0q7MLPo-u8?si=1", "https://song.link/y/l0q7MLPo-u8", "song"),
            ("https://music.apple.com/us/album/x/203925464?i=203925465", "https://song.link/i/203925465", "song"),
            ("https://open.spotify.com/album/1?si=me&utm_source=x", "https://song.link/https://open.spotify.com/album/1", "album"),
            ("https://soundcloud.com/artist/a-song?in=a&utm_medium=b#t=1", "https://song.link/https://soundcloud.com/artist/a-song?in=a", "song"),
            ("https://song.link/s/abc", "https://song.link/s/abc", "link"),
        ] {
            let smart = convert(from).unwrap();
            assert_eq!((smart.link.as_str(), smart.kind), (to, kind), "{from}");
        }
    }

    #[test]
    fn other_links_are_refused() {
        for bad in [
            "https://example.com/track/1", "https://notspotify.com/track/1", "https://open.spotify.com/playlist/1", "https://open.spotify.com/",
            "https://www.youtube.com/@someone", "https://youtu.be/", "https://song.link/", "javascript:alert(1)", "привет", "",
        ] {
            assert!(convert(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn links_are_found_in_text_and_times_are_short() {
        assert_eq!(address("Слушай 🎧 https://a.b/c сейчас"), Some("https://a.b/c"));
        assert_eq!(address("nothing here"), None);
        let day = 86_400_000;
        assert_eq!((ago(5, 5), ago(0, 3_600_000 * 5), ago(0, day * 3)), ("just now".into(), "5h ago".into(), "3d ago".into()));
        assert!(ago(0, day * 30).ends_with("1970") || ago(0, day * 30).ends_with("1969"));
    }
}
