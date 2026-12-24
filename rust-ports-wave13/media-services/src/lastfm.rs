//! Last.fm: what the user listens to. Last.fm wants the API key in the address, so no error
//! here ever repeats an address.
use crate::{
    shared::{self, label, list, pref, Got, Page, Tray, Trouble},
    vault,
};
use chrono::{DateTime, Utc};
use md5::{Digest, Md5};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, encode_component, encode_form_query, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://ws.audioscrobbler.com/2.0/";
const SITE: &str = "https://www.last.fm";
/// Last.fm's picture for "no picture".
const BLANK: &str = "2a96cbd8b46e442fc41c2b86b821562f";
/// Vault with the account that may love tracks.
const ACCOUNT: &str = "account";
/// Command name, tray resource, background lease and vault.
const MENUBAR: &str = "menubar";
const PERIODS: [(&str, &str); 5] = [
    ("7day", "Last 7 Days"),
    ("1month", "Last Month"),
    ("3month", "Last 3 Months"),
    ("6month", "Last 6 Months"),
    ("12month", "Last 12 Months"),
];

struct Api {
    key: String,
    user: String,
}

/// Last.fm sends one result as an object and more as an array.
fn many(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(rows) => rows.iter().collect(),
        Value::Object(_) => vec![value],
        _ => vec![],
    }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn explain(code: u64, status: u16) -> Trouble {
    match code {
        6 => Trouble::setup("Last.fm does not know this user", "Check the username in the extension settings."),
        10 => Trouble::setup("The API key does not work", "Last.fm does not accept it. Check the key in the extension settings."),
        26 => Trouble::setup("The API key is suspended", "Last.fm has blocked it. Create another one at last.fm/api."),
        13 => Trouble::setup("The API secret does not work", "Check in the extension settings that it belongs to the key."),
        17 => Trouble::new("This profile is private", "The user hides recent tracks. That is set in the privacy settings on Last.fm."),
        29 => Trouble::new("Too many requests", "Last.fm asks for a short pause. Try again in a minute."),
        4 | 9 => Trouble::new("Last.fm is no longer connected", "Connect your account again to love tracks."),
        14 => Trouble::new("Access is not allowed yet", "Allow it on the page in your browser, then choose Finish Connecting again."),
        15 => Trouble::new("This took too long", "Last.fm has withdrawn the request. Connect your account again."),
        8 | 11 | 16 => Trouble::new("Last.fm has a problem", "It could not answer right now. Try again later."),
        _ => shared::refused(status),
    }
}

/// Last.fm puts its reason in the body, with varying status codes. The body therefore wins.
fn answer(reply: &web::Reply) -> Got<Value> {
    let body = reply.json();
    if let Some(code) = body.as_ref().ok().and_then(|body| number(&body["error"])) {
        return Err(explain(code, if reply.ok() { 500 } else { reply.status }));
    }
    if !reply.ok() {
        return Err(shared::refused(reply.status));
    }
    Ok(body?)
}

impl Api {
    fn new(payload: &Value) -> Got<Self> {
        let (key, user) = (pref(payload, "apikey"), pref(payload, "username"));
        if key.is_empty() || user.is_empty() {
            return Err(Trouble::setup(
                "Set up Last.fm",
                "Enter your API key and username in the extension settings. A key is free at last.fm/api.",
            ));
        }
        Ok(Self { key: key.into(), user: user.into() })
    }

    async fn get(&self, method: &str, params: &[(&str, &str)]) -> Got<Value> {
        let mut address = format!("{API}?method={method}&api_key={}&format=json", encode_component(&self.key));
        for (name, value) in params {
            address.push_str(&format!("&{name}={}", encode_component(value)));
        }
        answer(&web::Request::get(address).send().await?)
    }

    /// A signed call: Last.fm's own MD5 scheme over the sorted parameters and the secret.
    async fn signed(&self, secret: &str, method: &str, params: &[(&str, &str)]) -> Got<Value> {
        if secret.is_empty() {
            return Err(Trouble::setup("The API secret is missing", "Enter it in the extension settings. It is shown next to your API key."));
        }
        let mut fields: Vec<(&str, &str)> = vec![("method", method), ("api_key", &self.key)];
        fields.extend(params);
        let signature = sign(&mut fields, secret);
        fields.extend([("api_sig", signature.as_str()), ("format", "json")]);
        let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        answer(&web::Request::new(reqwest::Method::POST, API).body(web::Body::Form(form)).send().await?)
    }

    async fn recent(&self, limit: usize) -> Got<Vec<Value>> {
        let body = self
            .get("user.getrecenttracks", &[("user", self.user.as_str()), ("limit", &limit.to_string())])
            .await?;
        if !body["recenttracks"].is_object() {
            return Err("Last.fm sent an answer in an unknown format".into());
        }
        // The track playing now comes on top of the limit.
        Ok(many(&body["recenttracks"]["track"]).into_iter().filter_map(|raw| entry("track", raw)).take(limit).collect())
    }

    async fn top(&self, what: &'static str, period: &str, limit: usize) -> Got<Vec<Value>> {
        let (method, outer) = match what {
            "artist" => ("user.gettopartists", "topartists"),
            "album" => ("user.gettopalbums", "topalbums"),
            _ => ("user.gettoptracks", "toptracks"),
        };
        let params = [("user", self.user.as_str()), ("period", period), ("limit", &limit.to_string())];
        let body = self.get(method, &params).await?;
        if !body[outer].is_object() {
            return Err("Last.fm sent an answer in an unknown format".into());
        }
        Ok(many(&body[outer][what]).into_iter().filter_map(|raw| entry(what, raw)).take(limit).collect())
    }
}

fn sign(fields: &mut [(&str, &str)], secret: &str) -> String {
    fields.sort_unstable();
    let mut hash = Md5::new();
    for (name, value) in fields.iter() {
        hash.update(name);
        hash.update(value);
    }
    hash.update(secret);
    format!("{:x}", hash.finalize())
}

fn cover(images: &Value) -> Option<String> {
    ["extralarge", "large", "medium"].iter().find_map(|size| {
        let image = list(images).iter().find(|image| image["size"] == *size)?;
        shared::picture(ui::text(image, "#text")).filter(|link| !link.contains(BLANK))
    })
}

/// One track, artist or album, whichever call it came from.
fn entry(what: &str, raw: &Value) -> Option<Value> {
    let name = ui::clean_line(raw["name"].as_str()?, 500);
    let artist = &raw["artist"];
    let artist = artist["name"].as_str().or_else(|| artist["#text"].as_str()).unwrap_or_default();
    Some(json!({
        "type": what,
        "name": name,
        "artist": ui::clean_line(artist, 500),
        "album": ui::clean_line(ui::text(&raw["album"], "#text"), 500),
        "url": web::safe_link(ui::text(raw, "url")),
        "image": cover(&raw["image"]),
        "plays": number(&raw["playcount"]),
        "playing": raw["@attr"]["nowplaying"] == "true",
        "at": number(&raw["date"]["uts"]),
    }))
}

/// The page of a track is `<artist page>/_/<track>`.
fn artist_url(item: &Value) -> Option<String> {
    let url = ui::text(item, "url");
    match ui::text(item, "type") {
        "artist" => web::safe_link(url),
        "album" => web::safe_link(url.rsplit_once('/')?.0),
        _ => web::safe_link(url.split_once("/_/")?.0),
    }
}

fn album_url(item: &Value) -> Option<String> {
    let album = ui::text(item, "album");
    (!album.is_empty()).then(|| artist_url(item)).flatten().map(|artist| format!("{artist}/{}", encode_form_query(album)))
}

fn full_name(item: &Value) -> String {
    let (artist, name) = (ui::text(item, "artist"), ui::text(item, "name"));
    if artist.is_empty() { name.into() } else { format!("{artist} - {name}") }
}

fn when(item: &Value) -> String {
    if item["playing"] == true {
        return "Playing now".into();
    }
    item["at"]
        .as_i64()
        .and_then(|at| DateTime::from_timestamp(at, 0))
        .map(|at| shared::ago(at, Utc::now()))
        .unwrap_or_default()
}

fn limit(payload: &Value) -> usize {
    pref(payload, "limit").parse().unwrap_or(24).clamp(1, 200)
}

fn known_period(value: &str) -> &'static str {
    PERIODS.iter().find(|(period, _)| *period == value).unwrap_or(&PERIODS[0]).0
}

// Lists of songs, artists and albums

async fn load(command: &str, payload: &Value, state: &mut Value) {
    let period = known_period(ui::text(state, "period"));
    let limit = limit(payload);
    let result = async {
        let api = Api::new(payload)?;
        Ok::<_, Trouble>(match command {
            "songs" => json!([api.top("track", period, limit).await?]),
            "artists" => json!([api.top("artist", period, limit).await?]),
            "albums" => json!([api.top("album", period, limit).await?]),
            "recent" => json!([api.recent(limit).await?]),
            _ => json!([api.top("track", period, 6).await?, api.recent(10).await?]),
        })
    }
    .await;
    match result {
        Ok(lists) => {
            state["lists"] = lists;
            state["trouble"] = Value::Null;
        }
        Err(trouble) => {
            state["lists"] = json!([]);
            state["trouble"] = trouble.to_json();
        }
    }
}

fn open_actions(view: &mut ui::View, item: &Value) -> Vec<String> {
    let mut ids = vec![];
    let what = ui::text(item, "type");
    if let Some(url) = item["url"].as_str() {
        ids.push(view.action("Open on Last.fm", "open", url));
    }
    if what != "artist" {
        if let Some(url) = artist_url(item) {
            ids.push(view.action("Open Artist", "open", url));
        }
    }
    if let Some(url) = album_url(item) {
        ids.push(view.action("Open Album", "open", url));
    }
    ids.push(view.action("Copy Name", "copy", full_name(item)));
    if let Some(url) = item["url"].as_str() {
        ids.push(view.action("Copy URL", "copy", url));
    }
    ids
}

fn tile(view: &mut ui::View, id: String, item: &Value, rank: Option<usize>) -> Value {
    let what = ui::text(item, "type");
    let content = match item["image"].as_str() {
        Some(url) => json!({"source": url}),
        None => json!(if what == "artist" { "Person" } else { "Music" }),
    };
    let plays = item["plays"].as_u64().map(|n| shared::count(n, "play", "plays")).unwrap_or_default();
    let artist = if what == "artist" { "" } else { ui::text(item, "artist") };
    let subtitle: Vec<String> =
        [artist.to_owned(), plays, when(item)].into_iter().filter(|text| !text.is_empty()).collect();
    let title = match rank {
        Some(rank) => format!("{rank}. {}", ui::text(item, "name")),
        None => ui::text(item, "name").to_owned(),
    };
    let ids = open_actions(view, item);
    ui::node(
        "Grid.Item",
        json!({"id": id, "title": title, "subtitle": subtitle.join(" \u{b7} "), "content": content, "actionIds": ids}),
        vec![],
    )
}

fn render(command: &str, state: &mut Value) -> Value {
    let headings: &[&str] = match command {
        "songs" => &["Top songs"],
        "artists" => &["Top artists"],
        "albums" => &["Top albums"],
        "recent" => &["Recent songs"],
        _ => &["Top songs", "Recent songs"],
    };
    let mut view = ui::View::default();
    let mut sections = vec![];
    for (part, (heading, items)) in headings.iter().zip(list(&state["lists"])).enumerate() {
        let ranked = !heading.starts_with("Recent");
        let rows = list(items)
            .iter()
            .enumerate()
            .map(|(index, item)| tile(&mut view, format!("{part}-{index}"), item, ranked.then_some(index + 1)))
            .collect();
        sections.push(shared::group("Grid", heading, "", rows));
    }
    let trouble = Trouble::from_json(&state["trouble"]);
    let page = Page { kind: "Grid", query: "", hint: "Filter by name or artist", back: false, more: false };
    let nothing = ("Nothing here yet", "Last.fm has no plays for this user in this period.");
    let mut root = page.root(&mut view, trouble.as_ref(), sections, nothing);
    // The whole list is here, so the app itself filters it.
    root["props"]["__hasServerSearch"] = false.into();
    root["props"]["filtering"] = true.into();
    root["props"]["columns"] = 6.into();
    root["props"]["fit"] = "fill".into();
    if command != "recent" {
        let period = known_period(ui::text(state, "period"));
        root["props"]["searchBarAccessory"] = view.dropdown("Period", period, "period", PERIODS.into_iter());
    }
    let title = if command == "combined" { "Top and Recent Songs" } else { headings[0] };
    shared::finish(view, state, title, root)
}

// Now Playing

/// Reads the latest track, and what Last.fm knows about it.
async fn load_now(payload: &Value, state: &mut Value) {
    let result = async {
        let api = Api::new(payload)?;
        let Some(track) = api.recent(1).await?.into_iter().next() else { return Ok((Value::Null, Value::Null)) };
        let params = [
            ("artist", ui::text(&track, "artist")),
            ("track", ui::text(&track, "name")),
            ("username", api.user.as_str()),
        ];
        // Extra facts only. A new song is often unknown here, and the track itself still shows.
        let info = api.get("track.getInfo", &params).await.unwrap_or_default();
        Ok::<_, Trouble>((track, info["track"].clone()))
    }
    .await;
    match result {
        Ok((track, info)) => {
            state["track"] = track;
            state["info"] = info;
            state["trouble"] = Value::Null;
        }
        Err(trouble) => state["trouble"] = trouble.to_json(),
    }
}

async fn account(ctx: &ExtensionContext) -> Value {
    vault::load(ctx, ACCOUNT).await.unwrap_or_else(|_| json!({}))
}

async fn render_now(ctx: &ExtensionContext, payload: &Value, state: &mut Value, note: Option<&str>) -> Value {
    let account = account(ctx).await;
    let (track, info) = (state["track"].clone(), state["info"].clone());
    let trouble = Trouble::from_json(&state["trouble"]);
    let mut view = ui::View::default();
    let mut ids = vec![];
    let connected = account["session"].is_string();
    let can_sign = !pref(payload, "apiSecret").is_empty();
    let loved = number(&info["userloved"]) == Some(1);
    let mut markdown = String::new();
    let mut rows = vec![];
    if let Some(note) = note {
        markdown.push_str(&format!("{}\n\n", ui::escape_markdown(note)));
    }
    if let Some(trouble) = &trouble {
        markdown.push_str(&format!("# {}\n\n{}\n\n", ui::escape_markdown(&trouble.title), ui::escape_markdown(&trouble.message)));
        if trouble.setup {
            ids.push(view.action("Open Settings", "settings", Value::Null));
        }
        ids.push(view.action("Refresh", "refresh", Value::Null));
    } else if track.is_object() {
        markdown.push_str(&format!(
            "# {}\n\n{}\n\n",
            ui::escape_markdown(ui::text(&track, "name")),
            ui::escape_markdown(ui::text(&track, "artist"))
        ));
        if let Some(image) = shared::picture(ui::text(&track, "image")) {
            markdown.push_str(&format!("![]({image})\n"));
        }
        let mut fact = |title: &str, text: String| {
            if !text.is_empty() {
                rows.push(label("Detail", title, text));
            }
        };
        fact("Played", when(&track));
        fact("Album", ui::text(&track, "album").into());
        fact("Your Plays", number(&info["userplaycount"]).map(shared::thousands).unwrap_or_default());
        fact("All Plays", number(&info["playcount"]).map(shared::thousands).unwrap_or_default());
        fact("Listeners", number(&info["listeners"]).map(shared::thousands).unwrap_or_default());
        let seconds = number(&info["duration"]).unwrap_or_default() / 1_000;
        fact("Length", if seconds > 0 { format!("{}:{:02}", seconds / 60, seconds % 60) } else { String::new() });
        let tags: Vec<String> =
            many(&info["toptags"]["tag"]).iter().map(|tag| ui::clean_line(ui::text(tag, "name"), 100)).take(8).collect();
        fact("Tags", tags.join(", "));
        if info.is_object() {
            fact("Loved", if loved { "Yes" } else { "No" }.into());
        }
        ids = open_actions(&mut view, &track);
        if connected && can_sign {
            let title = if loved { "Remove Love" } else { "Love Track" };
            let love = view.action(title, if loved { "unlove" } else { "love" }, Value::Null);
            ids.insert(1.min(ids.len()), love);
        }
        ids.push(view.action("Refresh", "refresh", Value::Null));
    } else {
        markdown.push_str("# Nothing played yet\n\nWhat you scrobble to Last.fm appears here.");
        ids.push(view.action("Refresh", "refresh", Value::Null));
    }
    if account["pending"].is_string() {
        let finish = view.action("Finish Connecting", "finish", Value::Null);
        ids.insert(0, finish);
    }
    if connected {
        rows.push(label("Detail", "Connected As", ui::text(&account, "name")));
        ids.push(view.action("Disconnect Last.fm", "disconnect", Value::Null));
    } else if trouble.is_none() {
        ids.push(view.action("Connect Last.fm to Love Tracks", "connect", Value::Null));
    }
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    if !rows.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    }
    shared::finish(view, state, "Now Playing", root)
}

async fn invoke_now(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let secret = pref(payload, "apiSecret");
    let fail = |trouble: Trouble| trouble.line();
    let mut note = None;
    match verb {
        "refresh" => load_now(payload, state).await,
        "love" | "unlove" => {
            let api = Api::new(payload).map_err(fail)?;
            let account = account(ctx).await;
            let track = &state["track"];
            let params = [
                ("artist", ui::text(track, "artist")),
                ("track", ui::text(track, "name")),
                ("sk", ui::text(&account, "session")),
            ];
            let result = api.signed(secret, if verb == "love" { "track.love" } else { "track.unlove" }, &params).await;
            if let Err(trouble) = result {
                if trouble == explain(9, 0) {
                    // Last.fm withdrew the access: only a new connection helps.
                    vault::clear(ctx, ACCOUNT).await?;
                    return Ok(render_now(ctx, payload, state, Some(&trouble.line())).await);
                }
                return Err(trouble.line());
            }
            if !state["info"].is_object() {
                state["info"] = json!({});
            }
            state["info"]["userloved"] = if verb == "love" { "1" } else { "0" }.into();
        }
        "connect" => {
            let api = Api::new(payload).map_err(fail)?;
            let body = api.signed(secret, "auth.getToken", &[]).await.map_err(fail)?;
            let token = body["token"].as_str().filter(|token| !token.is_empty()).ok_or("Last.fm did not start the connection")?;
            vault::save(ctx, ACCOUNT, json!({"pending": token})).await?;
            let page = format!("{SITE}/api/auth/?api_key={}&token={}", encode_component(&api.key), encode_component(token));
            ui::open_url(ctx, &page).await?;
            note = Some("Allow access on the page that opened in your browser. Then choose Finish Connecting.");
        }
        "finish" => {
            let api = Api::new(payload).map_err(fail)?;
            let pending = account(ctx).await;
            let result = api.signed(secret, "auth.getSession", &[("token", ui::text(&pending, "pending"))]).await;
            match result {
                Ok(body) => {
                    let (name, session) = (ui::text(&body["session"], "name"), ui::text(&body["session"], "key"));
                    if session.is_empty() {
                        return Err("Last.fm did not finish the connection".into());
                    }
                    let account = json!({"session": session, "name": ui::clean_line(name, 200)});
                    vault::save(ctx, ACCOUNT, account).await?;
                    note = Some("Last.fm is connected.");
                }
                Err(trouble) => {
                    if trouble == explain(15, 0) || trouble == explain(4, 0) {
                        vault::clear(ctx, ACCOUNT).await?;
                    }
                    return Ok(render_now(ctx, payload, state, Some(&trouble.line())).await);
                }
            }
        }
        "disconnect" => {
            let message = "Tezbar forgets the access to your account. You can connect it again at any time.";
            if !shared::confirm(ctx, "Disconnect Last.fm?", message, "Disconnect").await? {
                return Ok(sdk::unchanged());
            }
            vault::clear(ctx, ACCOUNT).await?;
        }
        _ => {}
    }
    Ok(render_now(ctx, payload, state, note).await)
}

// The menu

/// Drops additions like "(feat. X)", "[Remastered]" and " - Radio Edit" from the end of a title.
fn tidy(title: &str) -> &str {
    const START: [&str; 5] = ["feat. ", "feat ", "ft. ", "ft ", "featuring "];
    const INSIDE: [&str; 9] = [
        "remaster", "radio edit", "single version", "album version", "deluxe", "bonus track", "explicit", "mono version", "stereo version",
    ];
    let mut out = title.trim();
    loop {
        let in_brackets = out.ends_with([')', ']']);
        let at = if in_brackets { out.rfind(['(', '[']) } else { out.rfind(" - ") };
        let Some((rest, tail)) = at.and_then(|at| out.split_at_checked(at)) else { return out };
        let tail = tail.trim_start_matches(['(', '[', '-', ' ']).to_lowercase();
        let extra = START.iter().any(|word| tail.starts_with(word))
            || (in_brackets && tail.starts_with("with "))
            || INSIDE.iter().any(|word| tail.contains(word));
        if !extra || rest.trim().is_empty() {
            return out;
        }
        out = rest.trim_end();
    }
}

fn menu_title(track: &Value, prefs: &Value) -> String {
    let name = ui::text(track, "name");
    let name = if prefs["cleanupSongTitle"] == true { tidy(name) } else { name };
    let artist = ui::text(track, "artist");
    let text = if prefs["hideArtistName"] == true || artist.is_empty() { name.into() } else { format!("{name} - {artist}") };
    match ui::text(prefs, "nowPlayingLength").trim().parse().unwrap_or(20) {
        0 => text,
        max => shared::shorten(&text, max),
    }
}

struct Menu {
    tray: Tray,
    prefs: Option<Value>,
    turn: u64,
    last: Got<Vec<Value>>,
    note: Option<String>,
}

static MENU: Mutex<Menu> =
    Mutex::const_new(Menu { tray: Tray::new(MENUBAR), prefs: None, turn: 0, last: Ok(vec![]), note: None });

impl Menu {
    async fn draw(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let prefs = self.prefs.clone().unwrap_or_default();
        let fixed = |id: &str, text: &str| json!({"id": id, "title": shared::menu_text(text), "enabled": false});
        let playing = self.last.iter().flatten().find(|track| track["playing"] == true);
        let (mut title, mut tooltip) = (String::new(), "Last.fm: nothing is playing".to_owned());
        let mut items = vec![];
        match (&self.last, playing) {
            (Err(trouble), _) => {
                tooltip = format!("Last.fm: {}", trouble.title);
                items.push(fixed("status", &trouble.title));
                items.push(fixed("reason", &trouble.message));
            }
            (_, Some(track)) => {
                title = menu_title(track, &prefs);
                tooltip = shared::shorten(&full_name(track), 100);
                items.push(json!({"id": "open:playing", "title": shared::menu_text(&format!("Playing: {}", full_name(track)))}));
                if !ui::text(track, "album").is_empty() {
                    items.push(fixed("album", &format!("Album: {}", ui::text(track, "album"))));
                }
            }
            _ => items.push(fixed("status", "Nothing is playing")),
        }
        if let Some(note) = &self.note {
            items.push(fixed("note", note));
        }
        let recent: Vec<Value> = self
            .last
            .iter()
            .flatten()
            .enumerate()
            .filter(|(_, track)| track["playing"] != true)
            .take(5)
            .map(|(index, track)| json!({"id": format!("open:{index}"), "title": shared::menu_text(&full_name(track))}))
            .collect();
        if !recent.is_empty() {
            items.push(json!({"id": "earlier", "kind": "section", "title": "Played before"}));
            items.extend(recent);
        }
        items.extend([
            json!({"id": "line", "kind": "separator", "title": "-"}),
            json!({"id": "details", "title": "Show Now Playing", "commandName": "now-playing"}),
            json!({"id": "refresh", "title": "Refresh Now"}),
            json!({"id": "remove", "title": "Remove This Menu"}),
        ]);
        self.tray.show(ctx, &title, &tooltip, items).await
    }
}

/// Asks Last.fm without holding the menu, so that the menu stays usable meanwhile.
async fn update(ctx: &ExtensionContext) -> Result<(), String> {
    let (prefs, turn) = {
        let menu = MENU.lock().await;
        let Some(prefs) = menu.prefs.clone() else { return Ok(()) };
        (prefs, menu.turn)
    };
    let result = async { Api::new(&json!({"preferences": prefs}))?.recent(6).await }.await;
    let mut menu = MENU.lock().await;
    if menu.turn != turn {
        return Ok(());
    }
    menu.last = result;
    menu.note = None;
    menu.draw(ctx).await
}

async fn activate(ctx: &ExtensionContext, prefs: Value) -> Result<(), String> {
    {
        let mut menu = MENU.lock().await;
        menu.turn += 1;
        menu.prefs = Some(prefs);
    }
    let shown = update(ctx).await;
    let mut menu = MENU.lock().await;
    let result = match shown {
        Ok(()) => menu.tray.retain(ctx).await,
        failed => failed,
    };
    if result.is_err() {
        menu.turn += 1;
        menu.prefs = None;
    }
    result
}

/// Follows the music every 30 seconds. It does nothing until the menu is switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(shared::wait(30)).await;
            let _ = update(&background).await;
        }
    })
}

/// Tezbar restarted. The settings are not part of this call; the copy in the vault is.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENUBAR {
        return Err("Unknown background key".into());
    }
    activate(ctx, vault::load(ctx, MENUBAR).await.unwrap_or_else(|_| json!({}))).await?;
    Ok(json!(true))
}

async fn menu_event(ctx: &ExtensionContext, action: &str) -> Result<(), String> {
    match action {
        "refresh" => update(ctx).await,
        "remove" => {
            let mut menu = MENU.lock().await;
            menu.tray.remove(ctx).await?;
            menu.turn += 1;
            menu.prefs = None;
            vault::clear(ctx, MENUBAR).await
        }
        _ => {
            let Some(which) = action.strip_prefix("open:") else { return Ok(()) };
            let track = {
                let menu = MENU.lock().await;
                let tracks = menu.last.as_deref().unwrap_or_default();
                match which.parse::<usize>() {
                    Ok(index) => tracks.get(index).cloned(),
                    Err(_) => tracks.iter().find(|track| track["playing"] == true).cloned(),
                }
            };
            let track = track.ok_or("This track is no longer in the list")?;
            ui::open_url(ctx, ui::text(&track, "url")).await.map(drop)
        }
    }
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENUBAR {
        return Err("Unknown tray resource".into());
    }
    // An error here would end the whole extension, so the menu shows it instead.
    if let Err(error) = menu_event(ctx, ui::text(params, "actionId")).await {
        let mut menu = MENU.lock().await;
        menu.note = Some(error);
        let _ = menu.draw(ctx).await;
    }
    Ok(json!(true))
}

async fn menubar(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    Api::new(payload).map_err(|trouble| trouble.line())?;
    let names = ["apikey", "username", "nowPlayingLength", "hideArtistName", "cleanupSongTitle"];
    let prefs: Value = names.iter().map(|name| ((*name).to_owned(), payload["preferences"][*name].clone())).collect();
    vault::save(ctx, MENUBAR, prefs.clone()).await?;
    activate(ctx, prefs).await?;
    let menu = MENU.lock().await;
    let place = if cfg!(target_os = "macos") { "menu bar" } else { "system tray" };
    Ok(sdk::no_view(&match &menu.last {
        Err(trouble) => trouble.line(),
        Ok(_) => format!("Last.fm is in the {place}"),
    }))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (command, op) {
        ("menubar", "extension:run-command") => return shared::told(menubar(ctx, payload).await),
        ("menubar", _) => return Ok(sdk::unchanged()),
        ("now-playing", "extension:run-command") => {
            load_now(payload, state).await;
            return Ok(render_now(ctx, payload, state, None).await);
        }
        ("now-playing", "extension:refresh-session") => {
            // The app asks for this on a timer. What is on screen stays if it fails.
            let before = state["track"].clone();
            let had_trouble = state["trouble"].is_object();
            let mut fresh = state.clone();
            tokio::time::timeout(Duration::from_secs(15), load_now(payload, &mut fresh)).await.ok();
            let changed = fresh["track"] != before || (had_trouble && fresh["trouble"].is_null());
            if !changed || fresh["trouble"].is_object() {
                return Ok(sdk::unchanged());
            }
            *state = fresh;
            return Ok(render_now(ctx, payload, state, None).await);
        }
        ("now-playing" | "combined" | "songs" | "recent" | "artists" | "albums", "extension:invoke-action") => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            let result = match verb.as_str() {
                "open" => ui::open_url(ctx, text).await,
                "copy" => shared::copy(ctx, text, "Copied").await,
                "settings" => shared::open_settings(ctx).await,
                _ if command == "now-playing" => invoke_now(ctx, &verb, payload, state).await,
                "period" => {
                    state["period"] = known_period(ui::text(&payload["formValues"], "value")).into();
                    load(command, payload, state).await;
                    Ok(render(command, state))
                }
                "refresh" => {
                    load(command, payload, state).await;
                    Ok(render(command, state))
                }
                _ => Ok(render(command, state)),
            };
            return shared::told(result);
        }
        ("combined" | "songs" | "recent" | "artists" | "albums", "extension:run-command") => {
            state["period"] = known_period(pref(payload, "period")).into();
            load(command, payload, state).await;
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(render(command, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_signed_the_way_lastfm_documents() {
        // md5("api_keyxxxxxxxxmethodauth.getSessiontokenyyyyyymysecret")
        let mut fields = [("token", "yyyyyy"), ("method", "auth.getSession"), ("api_key", "xxxxxxxx")];
        let expected = format!("{:x}", Md5::digest(b"api_keyxxxxxxxxmethodauth.getSessiontokenyyyyyymysecret"));
        assert_eq!(sign(&mut fields, "mysecret"), expected);
        assert_eq!(format!("{:x}", Md5::digest(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn one_result_and_many_results_read_the_same() {
        let one = json!({"name": "A"});
        assert_eq!(many(&one).len(), 1);
        assert_eq!(many(&json!([one, {}])).len(), 2);
        assert!(many(&json!("")).is_empty());
        assert!(entry("track", &json!({"artist": "x"})).is_none());
    }

    #[test]
    fn pages_are_derived_from_the_track_page() {
        let track = entry("track", &json!({"name": "Song", "artist": {"#text": "AC/DC"}, "album": {"#text": "Back in Black"},
            "url": "https://www.last.fm/music/AC%2FDC/_/Song"}))
        .unwrap();
        assert_eq!(artist_url(&track).as_deref(), Some("https://www.last.fm/music/AC%2FDC"));
        assert_eq!(album_url(&track).as_deref(), Some("https://www.last.fm/music/AC%2FDC/Back+in+Black"));
        let album = entry("album", &json!({"name": "B", "artist": {"name": "A"}, "url": "https://www.last.fm/music/A/B"})).unwrap();
        assert_eq!(artist_url(&album).as_deref(), Some("https://www.last.fm/music/A"));
        assert_eq!(artist_url(&json!({"type": "track", "url": null})), None);
    }

    #[test]
    fn covers_skip_the_placeholder() {
        let blank = format!("https://lastfm.freetls.fastly.net/i/u/300x300/{BLANK}.png");
        assert_eq!(cover(&json!([{"size": "extralarge", "#text": blank}, {"size": "large", "#text": ""}])), None);
        assert_eq!(
            cover(&json!([{"size": "large", "#text": "https://a.net/x.png"}])).as_deref(),
            Some("https://a.net/x.png")
        );
        assert_eq!(cover(&Value::Null), None);
    }

    #[test]
    fn additions_are_dropped_from_titles_only_when_they_are_additions() {
        for (title, expected) in [
            ("Song (feat. Someone)", "Song"),
            ("Song (feat. A) [Remastered 2011]", "Song"),
            ("Song - 2011 Remaster", "Song"),
            ("Song - Radio Edit", "Song"),
            ("Song (with B)", "Song"),
            ("Песня (feat. Кто-то)", "Песня"),
            ("Song (Part Two)", "Song (Part Two)"),
            ("Song (Feathers)", "Song (Feathers)"),
            ("Me - With You", "Me - With You"),
            ("(Remastered)", "(Remastered)"),
            (")", ")"),
            ("", ""),
        ] {
            assert_eq!(tidy(title), expected, "{title}");
        }
    }

    #[test]
    fn the_menu_title_follows_the_settings() {
        let track = json!({"name": "Группа крови (Remastered)", "artist": "Кино"});
        assert_eq!(menu_title(&track, &json!({"nowPlayingLength": "0"})), "Группа крови (Remastered) - Кино");
        let short = json!({"nowPlayingLength": "8", "cleanupSongTitle": true, "hideArtistName": true});
        assert_eq!(menu_title(&track, &short), "Группа\u{2026}");
        assert_eq!(menu_title(&track, &json!({"nowPlayingLength": "x"})).chars().count(), 20);
    }

    #[test]
    fn the_reason_in_the_body_wins_over_the_status() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() };
        assert_eq!(answer(&reply(403, r#"{"error":10,"message":"x"}"#)).unwrap_err().title, "The API key does not work");
        assert_eq!(answer(&reply(200, r#"{"error":29}"#)).unwrap_err().title, "Too many requests");
        assert!(answer(&reply(502, "<html>")).unwrap_err().message.contains("HTTP 502"));
        assert!(answer(&reply(200, "<html>")).is_err());
        assert!(answer(&reply(200, "{}")).is_ok());
    }
}
