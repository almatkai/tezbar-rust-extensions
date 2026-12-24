//! Navidrome: search and album lists through the Subsonic API of the user's own server.
use crate::shared::{self, Gallery, Step};
use serde_json::{json, Value};
use std::{fmt::Write, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const RECENT: &str = "recent-searches";
const RECENT_KEPT: usize = 10;

// ---- The server ----

struct Server {
    base: String,
    user: String,
    password: String,
}

/// MD5, which the Subsonic sign-in asks for. It protects nothing here beyond what the protocol does.
fn md5(input: &[u8]) -> String {
    const SHIFTS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut message = input.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend((input.len() as u64).wrapping_mul(8).to_le_bytes());
    let mut state = [0x6745_2301_u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in message.as_chunks::<64>().0 {
        let words: Vec<u32> = block.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        let [mut a, mut b, mut c, mut d] = state;
        for round in 0..64_usize {
            let (mixed, word) = match round / 16 {
                0 => ((b & c) | (!b & d), round),
                1 => ((d & b) | (!d & c), (5 * round + 1) % 16),
                2 => (b ^ c ^ d, (3 * round + 5) % 16),
                _ => (c ^ (b | !d), (7 * round) % 16),
            };
            let constant = (((round + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(mixed).wrapping_add(constant).wrapping_add(words[word]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(SHIFTS[round / 16][round % 4]));
        }
        for (total, part) in state.iter_mut().zip([a, b, c, d]) {
            *total = total.wrapping_add(part);
        }
    }
    hex(&state.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The service sends a single entry without a list around it.
fn many(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(list) => list.clone(),
        Value::Object(_) => vec![value.clone()],
        _ => vec![],
    }
}

/// The content of an answer, or what went wrong. A failure also comes with HTTP 200.
fn unpack(answer: &Value) -> Result<Value, String> {
    let body = &answer["subsonic-response"];
    if body["status"] == "ok" {
        return Ok(body.clone());
    }
    if !body.is_object() {
        return Err("The answer is not from Navidrome. Check the server address in the extension settings.".into());
    }
    Err(match shared::int(&body["error"]["code"]) {
        Some(40 | 41 | 44) => "Navidrome rejected the user name or password. Check them in the extension settings.".into(),
        Some(50) => "Your Navidrome user is not allowed to do this".into(),
        _ => format!("Navidrome said: {}", shared::clip(&shared::show(&body["error"]["message"]), 200)),
    })
}

impl Server {
    fn new(payload: &Value) -> Result<Self, String> {
        let base = shared::base_address(&shared::preference(payload, "serverUrl"))?;
        let user = shared::preference(payload, "username");
        // A password may begin or end with a space.
        let password = ui::text(&payload["preferences"], "password").to_owned();
        if user.is_empty() || password.is_empty() {
            return Err("Add your Navidrome user name and password in the extension settings.".into());
        }
        Ok(Self { base, user, password })
    }

    /// The password itself is never sent, only a value that is different every time.
    fn request(&self, endpoint: &str, params: &str) -> Result<web::Request, String> {
        let mut salt = [0_u8; 12];
        getrandom::fill(&mut salt).map_err(|_| "The system could not create a random number")?;
        let salt = hex(&salt);
        let token = md5(format!("{}{salt}", self.password).as_bytes());
        let user = sdk::encode_component(&self.user);
        Ok(web::Request::get(format!("{}/rest/{endpoint}?u={user}&t={token}&s={salt}&v=1.16.1&c=Tezbar&f=json{params}", self.base)).allow_http())
    }

    fn name(&self, what: &str) -> String {
        shared::account_key(&format!("{}\n{}", self.user, self.password), &format!("{}/{what}", self.base))
    }

    async fn ask(&self, endpoint: &str, params: &str, fresh: bool) -> Result<Arc<Value>, String> {
        shared::cached(&self.name(&format!("{endpoint}{params}")), fresh, async { unpack(&self.request(endpoint, params)?.json().await?) }).await
    }

    fn page(&self, kind: &str, id: &str) -> String {
        format!("{}/app/#/{kind}/{}/show", self.base, sdk::encode_component(id))
    }

    /// Loads the covers of these entries. Their addresses carry the sign-in, so the app never
    /// gets to see them.
    async fn covers<'a>(&self, entries: impl Iterator<Item = &'a Value>, size: u16) {
        let jobs = entries
            .filter_map(|entry| {
                let id = shared::show(&entry["coverArt"]);
                let params = format!("&id={}&size={size}", sdk::encode_component(&id));
                (!id.is_empty()).then(|| Some((self.cover(entry, size), self.request("getCoverArt", &params).ok()?)))?
            })
            .take(60)
            .collect();
        shared::fetch_pictures(jobs).await;
    }

    fn cover(&self, entry: &Value, size: u16) -> String {
        self.name(&format!("cover/{size}/{}", shared::show(&entry["coverArt"])))
    }
}

// ---- Rows ----

/// 3905 seconds become "1h 5m", or "3:05" for a song.
fn length(seconds: Option<i64>, song: bool) -> String {
    match seconds.filter(|s| *s > 0) {
        Some(s) if song && s < 3600 => format!("{}:{:02}", s / 60, s % 60),
        Some(s) if s < 60 => format!("{s}s"),
        Some(s) => shared::runtime(s / 60),
        None => String::new(),
    }
}

struct Entry {
    kind: &'static str,
    title: String,
    subtitle: String,
    notes: Vec<String>,
    page: String,
    cover: String,
}

fn entry(server: &Server, kind: &'static str, raw: &Value) -> Option<Entry> {
    let field = |name: &str| shared::show(&raw[name]);
    let title = if kind == "song" { field("title") } else { field("name") };
    // Navidrome has no page for a song, so its album opens.
    let (page_kind, id) = if kind == "song" { ("album", field("albumId")) } else { (kind, field("id")) };
    if title.is_empty() || id.is_empty() {
        return None;
    }
    let count = |name: &str, one: &str| shared::int(&raw[name]).map(|n| shared::count(n, one)).unwrap_or_default();
    let seconds = shared::int(&raw["duration"]);
    let (subtitle, notes) = match kind {
        "artist" => (String::new(), vec![count("albumCount", "album")]),
        "album" => (field("artist"), vec![field("year"), count("songCount", "song")]),
        "song" => ([field("artist"), field("album")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · "), vec![length(seconds, true)]),
        _ => (shared::clip(&field("comment"), 80), vec![count("songCount", "song"), length(seconds, false)]),
    };
    Some(Entry { kind, title, subtitle, notes, page: server.page(page_kind, &id), cover: server.cover(raw, 100) })
}

fn row(view: &mut ui::View, gallery: &mut Gallery, index: usize, entry: &Entry, query: &str) -> Value {
    let actions = [
        view.action("Open in Navidrome", "visit", json!({"link": entry.page, "q": query})),
        view.action("Copy Name", "copy", entry.title.as_str()),
        view.action("Copy Link", "copy", entry.page.as_str()),
    ];
    let glyph = match entry.kind {
        "artist" => "🎤",
        "album" => "💿",
        "song" => "🎵",
        _ => "📃",
    };
    let cover = gallery.show(&entry.cover);
    let icon = if cover.is_empty() { glyph } else { &cover };
    shared::row(&format!("{}-{index}", entry.kind), &entry.title, &entry.subtitle, icon, &entry.notes, &actions)
}

// ---- Screens ----

async fn recent(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, RECENT).await?;
    let mut view = ui::View::default();
    let mut rows = vec![];
    for (index, text) in shared::names(&store["items"]).iter().enumerate() {
        let actions = [
            view.action("Search Again", "set", json!({"q": text})),
            view.action("Remove from Recent Searches", "forget", text.as_str()),
            view.action("Clear Recent Searches", "forget", Value::Null),
        ];
        rows.push(shared::row(&format!("recent-{index}"), text, "", "🔎", &[], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "Search Navidrome", "Type an artist, an album, a song or a playlist", &[], None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your library"}), vec![ui::section("Recent Searches", rows)]);
    Ok(shared::finish(state, view, "Navidrome", root))
}

async fn remember(ctx: &ExtensionContext, query: &str) {
    let query = query.to_owned();
    // The page opens anyway, so a full disk is no reason to report a failure.
    let _ = sdk::update_store(ctx, RECENT, move |store| {
        let mut items = shared::names(&store["items"]);
        items.retain(|known| *known != query);
        items.insert(0, query);
        items.truncate(RECENT_KEPT);
        store["items"] = json!(items);
        Ok(())
    })
    .await;
}

async fn search(server: &Server, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let params = format!("&query={}&artistCount=5&albumCount=10&songCount=10", sdk::encode_component(&query));
    let (found, playlists) = tokio::join!(server.ask("search3", &params, fresh), server.ask("getPlaylists", "", fresh));
    let found = match found {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search Navidrome", &reason, "")),
    };
    let mut groups: Vec<(&str, &'static str, Vec<Value>)> = [("Artists", "artist"), ("Albums", "album"), ("Songs", "song")]
        .into_iter()
        .map(|(title, kind)| (title, kind, many(&found["searchResult3"][kind])))
        .collect();
    // The search does not cover playlists, and it is still useful when these cannot be loaded.
    let playlists = playlists.map(|all| many(&all["playlists"]["playlist"])).unwrap_or_default();
    let matching = playlists.into_iter().filter(|list| shared::matches(&query, &[ui::text(list, "name"), ui::text(list, "comment")]));
    groups.push(("Playlists", "playlist", matching.take(10).collect()));
    server.covers(groups.iter().flat_map(|(_, _, rows)| rows), 100).await;
    let mut view = ui::View::default();
    let mut gallery = Gallery::new();
    let mut sections = vec![];
    for (title, kind, raw) in &groups {
        let rows: Vec<Value> =
            raw.iter().filter_map(|raw| entry(server, kind, raw)).enumerate().map(|(index, entry)| row(&mut view, &mut gallery, index, &entry, &query)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        return Ok(shared::notice(state, view, "Nothing found", "Your library has nothing with that name", &[refresh], None));
    }
    Ok(shared::finish(state, view, "Navidrome", ui::node("List", json!({"searchBarPlaceholder": "Search your library"}), sections)))
}

async fn albums(server: &Server, kind: &str, title: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let found = match server.ask("getAlbumList2", &format!("&type={kind}&size=40"), fresh).await {
        Ok(found) => many(&found["albumList2"]["album"]),
        Err(reason) => return Ok(shared::failed(state, "Could not load the albums", &reason, "")),
    };
    server.covers(found.iter(), 200).await;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut gallery = Gallery::new();
    let mut tiles = vec![];
    for (index, raw) in found.iter().enumerate() {
        let Some(album) = entry(server, "album", raw) else { continue };
        let actions = [
            view.action("Open in Navidrome", "open", album.page.as_str()),
            view.action("Copy Album Name", "copy", album.title.as_str()),
            view.action("Copy Link", "copy", album.page.as_str()),
            refresh.clone(),
        ];
        let plays = shared::int(&raw["playCount"]).filter(|n| *n > 0 && kind == "frequent").map(|n| shared::count(n, "play"));
        let subtitle = [Some(album.subtitle.clone()), plays].into_iter().flatten().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        tiles.push(shared::tile(&format!("album-{index}"), &album.title, &subtitle, &gallery.show(&server.cover(raw, 200)), "💿", &actions));
    }
    if tiles.is_empty() {
        let text = if kind == "frequent" { "Play some music first" } else { "Your library is empty" };
        return Ok(shared::notice(state, view, "No albums found", text, &[refresh], None));
    }
    Ok(shared::finish(state, view, title, ui::node("Grid", json!({"columns": 5, "searchBarPlaceholder": "Filter albums"}), tiles)))
}

async fn playlists(server: &Server, state: &mut Value, fresh: bool) -> CoreResult {
    let found = match server.ask("getPlaylists", "", fresh).await {
        Ok(found) => many(&found["playlists"]["playlist"]),
        Err(reason) => return Ok(shared::failed(state, "Could not load the playlists", &reason, "")),
    };
    server.covers(found.iter(), 100).await;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut gallery = Gallery::new();
    let mut rows = vec![];
    for (index, entry) in found.iter().filter_map(|raw| entry(server, "playlist", raw)).take(500).enumerate() {
        rows.push(row(&mut view, &mut gallery, index, &entry, ""));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No playlists found", "Create one in Navidrome", &[refresh], None));
    }
    Ok(shared::finish(state, view, "Playlists", ui::node("List", json!({"searchBarPlaceholder": "Filter playlists"}), rows)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "search" { json!({"q": ""}) } else { json!({}) };
    let mut fresh = false;
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(verb, data) if verb == "visit" => {
            let reply = ui::open_url(ctx, ui::text(&data, "link")).await?;
            if !ui::text(&data, "q").is_empty() {
                remember(ctx, ui::text(&data, "q")).await;
            }
            return Ok(reply);
        }
        Step::Verb(_, data) => {
            sdk::update_store(ctx, RECENT, move |store| {
                let mut items = shared::names(&store["items"]);
                items.retain(|known| data.is_string() && data != known.as_str());
                store["items"] = json!(items);
                Ok(())
            })
            .await?;
        }
        Step::Done(reply) => return Ok(reply),
    }
    let server = match Server::new(payload) {
        Ok(server) => server,
        Err(reason) => return Ok(shared::failed(state, "Set up Navidrome", &reason, "")),
    };
    match command {
        "recently-added" => albums(&server, "newest", "Recently Added", state, fresh).await,
        "most-played" => albums(&server, "frequent", "Most Played", state, fresh).await,
        "playlists" => playlists(&server, state, fresh).await,
        _ if shared::query(state).is_empty() => recent(ctx, state).await,
        _ => search(&server, state, fresh).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_published_examples() {
        assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(md5(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"), "57edf4a22be3c955ac49da2e2107b67a");
        // The example in the Subsonic documentation.
        assert_eq!(md5(b"sesamec19b2d"), "26719a1196d2a940705a59634eb18eab");
    }

    #[test]
    fn answers_and_failures_are_told_apart() {
        let answer = |body: Value| unpack(&json!({"subsonic-response": body}));
        assert!(answer(json!({"status": "ok"})).is_ok());
        assert!(answer(json!({"status": "failed", "error": {"code": 40, "message": "x"}})).unwrap_err().contains("settings"));
        assert_eq!(answer(json!({"status": "failed", "error": {"code": 0, "message": "Нет"}})).unwrap_err(), "Navidrome said: Нет");
        assert!(unpack(&json!({})).unwrap_err().contains("server address") && unpack(&json!([])).is_err());
        assert_eq!((many(&json!({"id": 1})).len(), many(&json!([1, 2])).len(), many(&Value::Null).len()), (1, 2, 0));
    }

    #[test]
    fn entries_open_the_right_page() {
        let server = Server { base: "http://nas:4533/music".into(), user: "я".into(), password: "p".into() };
        let song = entry(&server, "song", &json!({"id": "s", "albumId": "al/1", "title": "Группа крови", "artist": "Кино", "album": "Альбом", "duration": 285})).unwrap();
        assert_eq!((song.page.as_str(), song.subtitle.as_str()), ("http://nas:4533/music/app/#/album/al%2F1/show", "Кино · Альбом"));
        assert_eq!(song.notes, ["4:45"]);
        assert!(entry(&server, "song", &json!({"title": "x"})).is_none() && entry(&server, "album", &Value::Null).is_none());
        assert_eq!([length(Some(3905), false), length(Some(45), false), length(Some(4000), true), length(None, true)], ["1h 5m", "45s", "1h 6m", ""]);
        let sent = server.request("ping", "").unwrap().url;
        assert!(sent.contains("u=%D1%8F&t=") && !sent.contains("p="), "{sent}");
    }
}
