//! Music Link Converter: finds the same song on other music services through song.link.
//!
//! The public song.link API was closed (it answers PUBLIC_API_ACCESS_DEPRECATED). The public
//! page of a song carries the same links as JSON, so that page is read instead.
use crate::shared::{self, between, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

/// The services that song.link knows, as it names them, and their shown names.
const PROVIDERS: [(&str, &str); 18] = [
    ("amazonMusic", "Amazon Music"),
    ("amazonStore", "Amazon Store"),
    ("anghami", "Anghami"),
    ("deezer", "Deezer"),
    ("appleMusic", "Apple Music"),
    ("itunes", "iTunes"),
    ("soundcloud", "SoundCloud"),
    ("tidal", "Tidal"),
    ("yandex", "Yandex Music"),
    ("youtube", "YouTube"),
    ("youtubeMusic", "YouTube Music"),
    ("spotify", "Spotify"),
    ("audiomack", "Audiomack"),
    ("audius", "Audius"),
    ("boomplay", "Boomplay"),
    ("napster", "Napster"),
    ("pandora", "Pandora"),
    ("spinrilla", "Spinrilla"),
];

const NO_SONG: &str = "That is not a link to a song or an album. Playlists, artists and profiles cannot be converted.";

// ---- The link to convert ----

fn known_service(host: &str) -> bool {
    const HOSTS: [&str; 22] = [
        "spotify.com", "spotify.link", "music.apple.com", "itunes.apple.com", "youtube.com", "youtu.be", "deezer.com", "deezer.page.link",
        "tidal.com", "soundcloud.com", "bandcamp.com", "pandora.com", "pandora.app.link", "napster.com", "audiomack.com", "audius.co",
        "anghami.com", "boomplay.com", "spinrilla.com", "song.link", "album.link", "odesli.co",
    ];
    HOSTS.iter().any(|known| host == *known || host.ends_with(&format!(".{known}"))) || host.starts_with("music.amazon.") || host.starts_with("music.yandex.")
}

fn plain_id(id: &str, length: usize) -> bool {
    id.len() == length && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// The song.link page for a link to a song or an album.
fn page_for(raw: &str) -> Result<String, String> {
    let mut url = web::safe_link(raw).and_then(|link| Url::parse(&link).ok()).ok_or("That is not a web address")?;
    let host = url.host_str().unwrap_or_default().trim_start_matches("www.").to_ascii_lowercase();
    if !known_service(&host) {
        return Err("song.link does not know that website. Use a link from a music service such as Spotify or Apple Music.".into());
    }
    let segments: Vec<String> = url.path_segments().into_iter().flatten().filter(|s| !s.is_empty()).map(str::to_owned).collect();
    if matches!(host.as_str(), "odesli.co" | "song.link" | "album.link") || host.ends_with(".song.link") || host.ends_with(".album.link") {
        let _ = url.set_scheme("https");
        return if segments.is_empty() { Err(NO_SONG.into()) } else { Ok(url.into()) };
    }
    let value = |key: &str| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    let youtube = host == "youtu.be" || host.ends_with("youtube.com");
    let video = value("v").or_else(|| (host == "youtu.be").then(|| segments.first().cloned()).flatten());
    // On these two sites the first part of the path is a user name, which can be any word.
    let named = host.ends_with("soundcloud.com") || host.ends_with("bandcamp.com");
    let wrong = ["playlist", "playlists", "artist", "artists", "user", "users", "channel", "station", "search"];
    let elsewhere = !named && !youtube && segments.iter().take(3).any(|s| wrong.contains(&s.as_str()));
    if segments.is_empty() || elsewhere || (youtube && video.is_none() && value("list").is_none()) {
        return Err(NO_SONG.into());
    }
    let after = |name: &str| segments.iter().position(|s| s == name).and_then(|at| segments.get(at + 1)).cloned();
    if let Some(id) = after("track").filter(|id| host.ends_with("spotify.com") && plain_id(id, 22)) {
        return Ok(format!("https://song.link/s/{id}"));
    }
    if let Some(id) = video.filter(|id| youtube && plain_id(id, 11)) {
        return Ok(format!("https://song.link/y/{id}"));
    }
    if let Some(id) = value("i").filter(|id| host.ends_with("apple.com") && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())) {
        return Ok(format!("https://song.link/i/{id}"));
    }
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
    Ok(format!("https://song.link/{url}"))
}

/// The first web address in some text, also without `https://` when the text is only that.
fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.contains("://") && text.contains('.') && !text.contains(char::is_whitespace) && text.contains('/') {
        return Some(format!("https://{text}"));
    }
    text.split_whitespace().take(2000).find(|word| word.starts_with("https://") || word.starts_with("http://")).map(str::to_owned)
}

// ---- The page of a song ----

/// A link that opens an installed music app, and nothing else.
fn app_link(raw: &str) -> Option<&str> {
    let (scheme, rest) = raw.split_once(':')?;
    let known = matches!(scheme, "spotify" | "itmss" | "music" | "musics" | "deezer" | "tidal" | "yandexmusic");
    let safe = !rest.is_empty() && raw.len() <= 500 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"/:.-_?=&%@".contains(&b));
    (known && safe).then_some(raw)
}

fn song(html: &str) -> Result<Value, String> {
    let script = between(html, "id=\"__NEXT_DATA__\"", "</script>").and_then(|(text, _)| text.split_once('>')).map(|(_, json)| json);
    let data: Value = script.and_then(|json| serde_json::from_str(json).ok()).ok_or("song.link's page has changed and cannot be read")?;
    let page = &data["props"]["pageProps"];
    let sections = page["pageData"]["sections"].as_array().filter(|_| !page["error"].is_object());
    let sections = sections.ok_or("song.link does not know this song. Check the link, or try one from another service.")?;
    let mut links: Vec<Value> = vec![];
    for link in sections.iter().flat_map(|section| shared::list(&section["links"])) {
        let key = shared::id(&link["platform"]);
        let Some(target) = web::safe_link(ui::text(link, "url")).filter(|_| !key.is_empty()) else { continue };
        if links.iter().all(|known| known["key"] != key) {
            links.push(json!({"key": key, "link": target, "app": app_link(ui::text(link, "nativeAppUriDesktop"))}));
        }
    }
    let about = &page["pageData"]["entityData"];
    Ok(json!({
        "title": shared::show(&about["title"]), "artist": shared::show(&about["artistName"]), "picture": shared::picture(&about["thumbnailUrl"]),
        "page": web::safe_link(ui::text(&page["pageData"], "pageUrl")), "links": links,
    }))
}

// ---- Screens ----

fn switched_off(choices: &Value) -> Vec<String> {
    shared::names(&choices["off"])
}

fn providers(state: &mut Value, choices: &Value) -> CoreResult {
    let off = switched_off(choices);
    let (screen, query) = (shared::top(state), shared::query(state));
    let show = match ui::text(&screen, "show") {
        "" => "all",
        show => show,
    };
    let mut view = ui::View::default();
    let options = [("all", "All Services"), ("on", "Enabled"), ("off", "Disabled")];
    let menu = shared::menu(&mut view, "Show", show, "set", json!({"$": "show"}), &options);
    let all = [view.action("Enable All", "all", true), view.action("Disable All", "all", false)];
    let mut rows = vec![];
    for (key, name) in PROVIDERS {
        let on = !off.iter().any(|known| known == key);
        if (show == "on" && !on) || (show == "off" && on) || !shared::matches(&query, &[name]) {
            continue;
        }
        let mut actions = vec![view.action(if on { "Disable" } else { "Enable" }, "switch", json!({"key": key, "on": !on}))];
        actions.extend(all.clone());
        rows.push(shared::row(key, name, "", if on { "✅" } else { "⬜" }, &[if on { "Enabled" } else { "Disabled" }.to_owned()], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No services here", "Choose “All Services” or clear the search", &all, Some(menu)));
    }
    let props = json!({"searchBarPlaceholder": "Filter services", "searchBarAccessory": menu});
    Ok(shared::finish(state, view, "Music Services", ui::node("List", props, rows)))
}

async fn convert(state: &mut Value, choices: &Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let typed = ui::text(&screen, "q").trim().to_owned();
    let mut view = ui::View::default();
    let manage = view.action("Manage Services", "push", json!({"screen": "providers", "q": "", "filter": "none"}));
    let source = if typed.is_empty() { screen["clip"].as_str().map(str::to_owned) } else { Some(address(&typed).unwrap_or(typed)) };
    let Some(source) = source else {
        let text = "Paste a link to a song or an album, or copy one before you open this command";
        return Ok(shared::notice(state, view, "Paste a music link", text, &[manage], None));
    };
    let page = match page_for(&source) {
        Ok(page) => page,
        Err(reason) => return Ok(shared::notice(state, view, "This link cannot be converted", &reason, &[manage], None)),
    };
    let load = async {
        let reply = web::Request::get(&page).follow().header("Accept", "text/html").send().await?;
        song(&shared::open_access("song.link", reply)?.text())
    };
    let found = match shared::cached(&page, fresh, load).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not convert the link", &reason, &page)),
    };
    let off = switched_off(choices);
    let mut links: Vec<(&str, &Value)> = vec![];
    for (key, name) in PROVIDERS.iter().filter(|(key, _)| !off.iter().any(|known| known == key)) {
        links.extend(shared::list(&found["links"]).iter().find(|link| link["key"] == *key).map(|link| (*name, link)));
    }
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let open_page = view.action("Open song.link Page", "open", ui::text(&found, "page"));
    if links.is_empty() {
        let text = "The song is on none of your enabled services";
        return Ok(shared::notice(state, view, "No links found", text, &[open_page, manage, refresh], None));
    }
    let plain: Vec<&str> = links.iter().map(|(_, link)| ui::text(link, "link")).collect();
    let labeled: Vec<String> = links.iter().map(|(name, link)| format!("{name}: {}", ui::text(link, "link"))).collect();
    let common = [
        view.action("Copy All Links", "copy", plain.join("\n")),
        view.action("Copy All Links with Names", "copy", labeled.join("\n")),
        open_page,
        view.action("Copy song.link Page", "copy", ui::text(&found, "page")),
        manage,
        refresh,
    ];
    let mut rows = vec![];
    for (name, link) in &links {
        let target = ui::text(link, "link");
        let mut actions = vec![view.action("Copy Link", "copy", target), view.action("Open Link", "open", target)];
        if let Some(app) = link["app"].as_str() {
            actions.push(view.action("Open in App", "app", app));
            actions.push(view.action("Copy App Link", "copy", app));
        }
        actions.extend(common.clone());
        rows.push(shared::row(ui::text(link, "key"), name, &shared::clip(target, 80), ui::text(&found, "picture"), &[], &actions));
    }
    let title = [ui::text(&found, "title"), ui::text(&found, "artist")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
    let props = json!({"searchBarPlaceholder": "Link to a song or an album"});
    Ok(shared::finish(state, view, "Convert Music Link", ui::node("List", props, vec![ui::section(&title, rows)])))
}

/// The link that is on the clipboard, if it is one that can be converted.
async fn clipboard(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.ok()?;
    address(&ui::bounded(reply.as_str()?, 4000)).filter(|link| page_for(link).is_ok())
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value) -> Result<Option<Value>, String> {
    match verb {
        "app" => {
            let target = data.as_str().and_then(app_link).ok_or("That link cannot be opened")?;
            ui::checked(sdk::open(ctx, target).await?, "Tezbar could not open the app")?;
            return Ok(Some(sdk::unchanged()));
        }
        "all" => {
            let off: Vec<&str> = if *data == true { vec![] } else { PROVIDERS.iter().map(|(key, _)| *key).collect() };
            shared::choose(ctx, "off", json!(off)).await?;
        }
        "switch" => {
            let key = ui::text(data, "key");
            let mut off = switched_off(&shared::choices(ctx).await);
            off.retain(|known| known != key);
            if data["on"] == false {
                off.push(key.to_owned());
            }
            shared::choose(ctx, "off", json!(off)).await?;
        }
        _ => {}
    }
    Ok(None)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "manage-providers" {
        json!({"screen": "providers", "q": "", "filter": "none"})
    } else if op == "extension:run-command" {
        let typed = ui::bounded(ui::text(&payload["argumentValues"], "text").trim(), 1000);
        let clip = if typed.is_empty() { clipboard(ctx).await } else { None };
        json!({"screen": "convert", "q": typed, "clip": clip})
    } else {
        json!({"screen": "convert", "q": ""})
    };
    let mut fresh = false;
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(verb, data) => {
            if let Some(reply) = act(ctx, &verb, &data).await? {
                return Ok(reply);
            }
        }
        Step::Done(reply) => return Ok(reply),
    }
    let choices = shared::choices(ctx).await;
    if shared::top(state)["screen"] == "providers" { providers(state, &choices) } else { convert(state, &choices, fresh).await }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn songs_lead_to_a_song_link_page() {
        for (from, to) in [
            ("https://open.spotify.com/track/0Jcij1eWd5bDMU5iPbxe2i?si=abc", "https://song.link/s/0Jcij1eWd5bDMU5iPbxe2i"),
            ("https://www.youtube.com/watch?v=l0q7MLPo-u8&list=x", "https://song.link/y/l0q7MLPo-u8"),
            ("https://music.youtube.com/watch?v=l0q7MLPo-u8", "https://song.link/y/l0q7MLPo-u8"),
            ("https://youtu.be/l0q7MLPo-u8?si=1", "https://song.link/y/l0q7MLPo-u8"),
            ("https://music.apple.com/us/album/x/203925464?i=203925465", "https://song.link/i/203925465"),
            ("https://open.spotify.com/album/1?si=me&utm_source=x", "https://song.link/https://open.spotify.com/album/1"),
            ("https://soundcloud.com/artist/a-song?in=a&utm_medium=b#t=1", "https://song.link/https://soundcloud.com/artist/a-song?in=a"),
            ("http://song.link/s/abc", "https://song.link/s/abc"),
        ] {
            assert_eq!(page_for(from).as_deref(), Ok(to), "{from}");
        }
        for bad in [
            "https://example.com/track/1", "https://notspotify.com/track/1", "https://open.spotify.com/playlist/1", "https://open.spotify.com/",
            "https://www.youtube.com/@someone", "https://youtu.be/", "https://song.link/", "javascript:alert(1)", "привет", "",
        ] {
            assert!(page_for(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn links_are_found_in_text() {
        assert_eq!(address("Слушай 🎧 https://a.b/c сейчас").as_deref(), Some("https://a.b/c"));
        assert_eq!(address("open.spotify.com/track/1").as_deref(), Some("https://open.spotify.com/track/1"));
        assert_eq!((address("nothing here"), address("file.txt"), address("")), (None, None, None));
    }

    #[test]
    fn only_music_apps_are_opened() {
        for good in ["spotify:track:0Jcij1eWd5bDMU5iPbxe2i", "itmss://itunes.apple.com/kz/album/_/1?i=2&mt=1&app=m"] {
            assert_eq!(app_link(good), Some(good));
        }
        for bad in ["file:///c:/windows", "https://a.b", "cmd:x", "spotify:", "spotify:a b", "spotify:\"x", "ms-settings:x", "", "spotify"] {
            assert_eq!(app_link(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_page_data_is_read() {
        let page = |data: Value| format!("<script id=\"__NEXT_DATA__\" type=\"application/json\">{}</script>", json!({"props": {"pageProps": data}}));
        let links = json!([{"platform": "spotify", "show": true}, {"platform": "deezer", "url": "https://www.deezer.com/track/1"},
            {"platform": "deezer", "url": "https://www.deezer.com/track/2"}, {"platform": "bad", "url": "javascript:x"}]);
        let found = song(&page(json!({"pageData": {"pageUrl": "https://song.link/i/1", "entityData": {"title": "Песня", "artistName": "Кино"},
            "sections": [{"sectionId": "x"}, {"links": links}]}}))).unwrap();
        assert_eq!(found["links"], json!([{"key": "deezer", "link": "https://www.deezer.com/track/1", "app": null}]));
        assert_eq!((found["title"].as_str(), found["page"].as_str()), (Some("Песня"), Some("https://song.link/i/1")));
        assert!(song(&page(json!({"error": {"statusCode": 400}, "pageData": {}}))).unwrap_err().contains("does not know"));
        assert!(song("<html>").unwrap_err().contains("changed"));
    }
}
