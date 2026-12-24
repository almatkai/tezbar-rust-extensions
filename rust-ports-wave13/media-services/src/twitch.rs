//! Twitch through the Helix API, with a Client ID and token the user made. Streams open in the
//! browser or in Streamlink, and a tray menu lists the followed channels that are live.
use crate::{
    shared::{self, label, list, pref, Got, Page, Tray, Trouble},
    vault,
};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::{
    process::{Child, Command},
    sync::Mutex,
};

const API: &str = "https://api.twitch.tv/helix/";
const HISTORY: &str = "history";
const MAX_HISTORY: usize = 20;
const MAX_ROWS: usize = 150;
/// Followed channels are drawn in steps, and Twitch is asked for at most ten pages of them.
const STEP: usize = 100;
const MAX_PAGES: usize = 10;
/// Command name, tray resource, background lease and vault.
const LIVE: &str = "live";
const PLAYER: &str = "player";
/// How long Streamlink may take to refuse. The tests allow for a busy computer.
const GRACE: Duration = Duration::from_secs(if cfg!(feature = "fixture-network") { 12 } else { 3 });

struct Auth {
    client: String,
    token: String,
}

impl Auth {
    fn new(payload: &Value) -> Got<Self> {
        let token = pref(payload, "authorization");
        // Token pages hand it out with one of these in front.
        let token = ["Bearer ", "bearer ", "oauth:"].iter().find_map(|p| token.strip_prefix(p)).unwrap_or(token).trim();
        let client = pref(payload, "clientId");
        if client.is_empty() || token.is_empty() {
            return Err(Trouble::setup(
                "Connect your Twitch account",
                "Enter a Client ID and an access token in the extension settings. Both come from an application you \
                 register at dev.twitch.tv; followed channels need the user:read:follows permission.",
            ));
        }
        Ok(Self { client: client.into(), token: token.into() })
    }

    async fn get(&self, path: &str) -> Got<Value> {
        let reply = web::Request::get(format!("{API}{path}"))
            .header("Client-Id", self.client.as_str())
            .bearer(&self.token)
            .send()
            .await?;
        match reply.status {
            401 => Err(Trouble::setup(
                "Twitch did not accept the sign-in",
                "The token has expired, or it was made for another Client ID. Enter a new one in the extension settings.",
            )),
            200..=299 => {
                let body = reply.json()?;
                if body["data"].is_array() { Ok(body) } else { Err("Twitch sent an answer in an unknown format".into()) }
            }
            status => Err(shared::refused(status)),
        }
    }

    async fn me(&self) -> Got<String> {
        let body = self.get("users").await?;
        body["data"][0]["id"].as_str().map(str::to_owned).ok_or_else(|| {
            Trouble::setup("This token has no user", "Make a user access token. An app access token cannot see followed channels.")
        })
    }

    /// The live channels among those the user follows, most watched first.
    async fn live(&self, me: &str) -> Got<Vec<Value>> {
        let body = self.get(&format!("streams/followed?user_id={}&first=100", encode_component(me))).await?;
        let mut rows: Vec<Value> = list(&body["data"]).iter().filter_map(stream).collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row["viewers"].as_u64()));
        Ok(rows)
    }
}

fn cursor(body: &Value) -> Option<String> {
    body["pagination"]["cursor"].as_str().filter(|c| !c.is_empty()).map(str::to_owned)
}

fn line(value: &Value, key: &str) -> String {
    ui::clean_line(ui::text(value, key), 500)
}

/// Login names are letters, digits and underscores. Anything else is not used in an address.
fn login(value: &Value, key: &str) -> Option<String> {
    let name = value[key].as_str()?;
    (!name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then(|| name.to_owned())
}

fn sized(raw: &str, width: u32, height: u32) -> Option<String> {
    let (width, height) = (width.to_string(), height.to_string());
    let raw = raw
        .replace("%{width}", &width)
        .replace("%{height}", &height)
        .replace("{width}", &width)
        .replace("{height}", &height);
    shared::picture(&raw)
}

/// One entry of `streams` or `streams/followed`.
fn stream(raw: &Value) -> Option<Value> {
    Some(json!({
        "type": "stream", "live": true,
        "id": raw["user_id"].as_str()?,
        "login": login(raw, "user_login")?,
        "name": line(raw, "user_name"),
        "title": line(raw, "title"),
        "game": line(raw, "game_name"),
        "viewers": raw["viewer_count"].as_u64(),
        "started": ui::text(raw, "started_at"),
        "language": ui::text(raw, "language"),
        "tags": raw["tags"],
        "preview": sized(ui::text(raw, "thumbnail_url"), 640, 360),
    }))
}

/// One entry of `search/channels`.
fn found_channel(raw: &Value) -> Option<Value> {
    Some(json!({
        "type": "stream", "live": raw["is_live"] == true,
        "id": raw["id"].as_str()?,
        "login": login(raw, "broadcaster_login")?,
        "name": line(raw, "display_name"),
        "title": line(raw, "title"),
        "game": line(raw, "game_name"),
        "started": ui::text(raw, "started_at"),
        "language": ui::text(raw, "broadcaster_language"),
        "tags": raw["tags"],
        "picture": shared::picture(ui::text(raw, "thumbnail_url")),
    }))
}

fn game(raw: &Value) -> Option<Value> {
    let art = ui::text(raw, "box_art_url").replace("52x72", "285x380");
    Some(json!({
        "type": "game", "id": raw["id"].as_str()?, "name": line(raw, "name"), "picture": sized(&art, 285, 380),
    }))
}

fn video(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str().filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))?;
    Some(json!({
        "type": "video", "id": id,
        "title": line(raw, "title"),
        "sort": ui::text(raw, "type"),
        "length": clock(ui::text(raw, "duration")),
        "views": raw["view_count"].as_u64(),
        "created": ui::text(raw, "created_at"),
        "picture": sized(ui::text(raw, "thumbnail_url"), 320, 180),
    }))
}

/// `3h8m33s` as `3:08:33`.
fn clock(raw: &str) -> String {
    let (mut parts, mut number) = ([0u64; 3], 0u64);
    for c in raw.chars() {
        match (c, c.to_digit(10)) {
            (_, Some(digit)) => number = number.saturating_mul(10).saturating_add(digit.into()),
            ('h', _) => parts[0] = std::mem::take(&mut number),
            ('m', _) => parts[1] = std::mem::take(&mut number),
            ('s', _) => parts[2] = std::mem::take(&mut number),
            _ => return String::new(),
        }
    }
    match parts {
        [0, 0, 0] => String::new(),
        [0, m, s] => format!("{m}:{s:02}"),
        [h, m, s] => format!("{h}:{m:02}:{s:02}"),
    }
}

fn uptime(started: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(started) else { return String::new() };
    let minutes = (Utc::now() - then.to_utc()).num_minutes().max(0);
    if minutes < 60 { format!("{minutes} min") } else { format!("{} h {} min", minutes / 60, minutes % 60) }
}

fn address(item: &Value) -> String {
    match ui::text(item, "type") {
        "game" => format!("https://www.twitch.tv/directory/game/{}", encode_component(ui::text(item, "name"))),
        "video" => format!("https://www.twitch.tv/videos/{}", ui::text(item, "id")),
        _ => format!("https://www.twitch.tv/{}", ui::text(item, "login")),
    }
}

type Rows = (Vec<Value>, Option<String>);

async fn following(auth: &Auth) -> Got<Vec<Value>> {
    let me = auth.me().await?;
    let mut rows = auth.live(&me).await?;
    let mut offline: Vec<Value> = vec![];
    let mut after = String::new();
    for _ in 0..MAX_PAGES {
        let body = auth
            .get(&format!("channels/followed?user_id={}&first=100&after={}", encode_component(&me), encode_component(&after)))
            .await?;
        for raw in list(&body["data"]) {
            let (Some(id), Some(login)) = (raw["broadcaster_id"].as_str(), login(raw, "broadcaster_login")) else { continue };
            if !rows.iter().chain(&offline).any(|row| row["id"] == id) {
                offline.push(json!({"type": "stream", "live": false, "id": id, "login": login, "name": line(raw, "broadcaster_name")}));
            }
        }
        match cursor(&body) {
            Some(next) => after = next,
            None => break,
        }
    }
    // What an offline channel streamed last is worth one request per hundred channels.
    for part in offline.chunks_mut(100) {
        let ids: Vec<String> = part.iter().map(|row| format!("broadcaster_id={}", encode_component(ui::text(row, "id")))).collect();
        let body = auth.get(&format!("channels?{}", ids.join("&"))).await?;
        for raw in list(&body["data"]) {
            if let Some(row) = part.iter_mut().find(|row| row["id"] == raw["broadcaster_id"]) {
                row["title"] = line(raw, "title").into();
                row["game"] = line(raw, "game_name").into();
                row["language"] = ui::text(raw, "broadcaster_language").into();
                row["tags"] = raw["tags"].clone();
            }
        }
    }
    offline.sort_by_key(|row| ui::text(row, "name").to_lowercase());
    rows.append(&mut offline);
    Ok(rows)
}

async fn fetch(auth: &Auth, screen: &Value, after: &str) -> Got<Rows> {
    let query = encode_component(ui::text(screen, "query"));
    let after = encode_component(after);
    let (path, read): (String, fn(&Value) -> Option<Value>) = match ui::text(screen, "kind") {
        "following" => return Ok((following(auth).await?, None)),
        "videos" => {
            let owner = encode_component(ui::text(&screen["owner"], "id"));
            let sort = encode_component(ui::text(screen, "sort"));
            (format!("videos?user_id={owner}&type={sort}&sort=time&first=50&after={after}"), video)
        }
        _ if query.is_empty() => return Ok((vec![], None)),
        "games" => (format!("search/categories?query={query}&first=50&after={after}"), game),
        _ => (format!("search/channels?query={query}&live_only=true&first=50&after={after}"), found_channel),
    };
    let body = auth.get(&path).await?;
    Ok((list(&body["data"]).iter().filter_map(read).collect(), cursor(&body)))
}

fn top(state: &mut Value) -> Option<&mut Value> {
    state["stack"].as_array_mut()?.last_mut()
}

async fn load(payload: &Value, state: &mut Value, more: bool) {
    let Some(screen) = top(state) else { return };
    let after = if more { ui::text(screen, "next").to_owned() } else { String::new() };
    let result = match Auth::new(payload) {
        Ok(auth) => fetch(&auth, screen, &after).await,
        Err(trouble) => Err(trouble),
    };
    let mut items = if more { list(&screen["items"]).to_vec() } else { vec![] };
    let limit = if screen["kind"] == "following" { usize::MAX } else { MAX_ROWS };
    match result {
        Ok((rows, next)) => {
            for row in rows {
                if items.len() < limit && !items.iter().any(|known| known["id"] == row["id"]) {
                    items.push(row);
                }
            }
            screen["next"] = json!(next.filter(|_| items.len() < limit));
            screen["trouble"] = Value::Null;
        }
        Err(trouble) => {
            screen["next"] = Value::Null;
            screen["trouble"] = trouble.to_json();
        }
    }
    screen["items"] = json!(items);
}

fn tags(item: &Value) -> Vec<String> {
    list(&item["tags"]).iter().filter_map(Value::as_str).map(|tag| ui::clean_line(tag, 100)).take(12).collect()
}

/// The side panel of a followed channel.
fn panel(item: &Value) -> Value {
    let mut markdown = format!("## {}\n\n", ui::escape_markdown(ui::text(item, "name")));
    if let Some(preview) = shared::picture(ui::text(item, "preview")) {
        markdown.push_str(&format!("![]({preview})\n\n"));
    }
    markdown.push_str(&ui::escape_markdown(ui::text(item, "title")));
    let live = item["live"] == true;
    let mut rows = vec![label("List.Item.Detail", "Status", if live { "Live" } else { "Offline" })];
    let mut fact = |title: &str, text: String| {
        if !text.is_empty() {
            rows.push(label("List.Item.Detail", title, text));
        }
    };
    fact("Viewers", item["viewers"].as_u64().map(shared::thousands).unwrap_or_default());
    fact("Live For", uptime(ui::text(item, "started")));
    fact(if live { "Category" } else { "Last Category" }, line(item, "game"));
    fact("Language", ui::text(item, "language").to_uppercase());
    fact("Tags", tags(item).join(", "));
    let metadata = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    let mut detail = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    detail["metadata"] = metadata;
    detail
}

fn row(view: &mut ui::View, item: &Value, kind: &str, recent: bool, player_first: bool) -> Value {
    let data = json!({"id": item["id"], "type": item["type"]});
    let what = ui::text(item, "type");
    let is_game = what == "game";
    let title = if what == "video" { ui::text(item, "title") } else { ui::text(item, "name") };
    let noun = match what {
        "game" => "Open Category in Browser",
        "video" => "Open Video in Browser",
        _ if item["live"] == true => "Open Stream in Browser",
        _ => "Open Channel in Browser",
    };
    let mut ids = vec![view.action(noun, "browse", data.clone())];
    // An offline channel has nothing Streamlink could play.
    if what == "video" || item["live"] == true || (recent && !is_game) {
        let watch = view.action("Watch in Streamlink", "watch", data.clone());
        ids.insert(usize::from(!player_first), watch);
    }
    if what == "stream" {
        ids.push(view.action("Open Chat", "chat", data.clone()));
        ids.push(view.action("Show Videos", "videos", data.clone()));
    }
    ids.push(view.action("Copy URL", "copy", address(item)));
    if recent {
        ids.push(view.action("Remove from Recents", "forget", data));
        ids.push(view.action("Clear Recents", "clear", kind));
    }
    let id = format!("{}-{}", if recent { "recent" } else { "result" }, ui::text(item, "id"));
    let picture = ui::text(item, "picture");
    if is_game {
        let content = if picture.is_empty() { json!("GameController") } else { json!({"source": picture}) };
        return ui::node("Grid.Item", json!({"id": id, "title": title, "content": content, "actionIds": ids}), vec![]);
    }
    let subtitle = match what {
        "video" => match ui::text(item, "sort") {
            "archive" => "Past broadcast".into(),
            "highlight" => "Highlight".into(),
            "upload" => "Upload".into(),
            other => other.to_owned(),
        },
        _ => line(item, "game"),
    };
    let facts = if what == "video" {
        vec![
            item["views"].as_u64().map(|n| format!("{} views", shared::compact(n))).unwrap_or_default(),
            ui::text(item, "length").to_owned(),
            shared::ago_text(ui::text(item, "created"), Utc::now()),
        ]
    } else if recent || item["live"] != true {
        vec![]
    } else {
        let viewers = item["viewers"].as_u64().map(|n| format!("{} watching", shared::compact(n)));
        vec![viewers.unwrap_or_default(), if kind == "following" { "Live".into() } else { uptime(ui::text(item, "started")) }]
    };
    let mut row = ui::list_item(&id, title, &subtitle, None, ids);
    row["props"]["icon"] = if picture.is_empty() { json!("Video") } else { json!({"source": picture}) };
    row["props"]["accessories"] =
        facts.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    if kind == "following" {
        row["children"] = json!([panel(item)]);
    } else if what == "stream" && !recent {
        // The title of the stream is what tells two channels of one game apart.
        row["props"]["subtitle"] = [subtitle.as_str(), ui::text(item, "title")]
            .iter()
            .filter(|text| !text.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" \u{b7} ")
            .into();
    }
    row
}

fn matches(item: &Value, wanted: &str) -> bool {
    ["name", "login", "game", "title"].iter().any(|key| ui::text(item, key).to_lowercase().contains(wanted))
}

async fn render(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let stack = list(&state["stack"]);
    let screen = stack.last().cloned().unwrap_or_default();
    let (kind, query) = (ui::text(&screen, "kind"), ui::text(&screen, "query"));
    let player_first = pref(payload, "primaryaction") == "streamlink";
    let layout = if kind == "games" { "Grid" } else { "List" };
    let mut view = ui::View::default();
    let items = list(&screen["items"]);
    let mut sections = vec![];
    let mut more = screen["next"].is_string();
    match kind {
        "following" => {
            let wanted = query.to_lowercase();
            let shown = screen["shown"].as_u64().map_or(STEP, |n| n as usize);
            let hits: Vec<&Value> = items.iter().filter(|item| matches(item, &wanted)).collect();
            more = hits.len() > shown;
            for (live, heading) in [(true, "Live"), (false, "Offline")] {
                let total = hits.iter().filter(|item| (item["live"] == true) == live).count();
                let rows = hits
                    .iter()
                    .take(shown)
                    .filter(|item| (item["live"] == true) == live)
                    .map(|item| row(&mut view, item, kind, false, player_first))
                    .collect();
                sections.push(shared::group(layout, heading, &total.to_string(), rows));
            }
        }
        _ => {
            if query.is_empty() && kind != "videos" {
                let saved = sdk::read_store(ctx, HISTORY).await.unwrap_or_default();
                let rows = list(&saved[kind]).iter().map(|item| row(&mut view, item, kind, true, player_first)).collect();
                sections.push(shared::group(layout, "Opened before", "", rows));
            }
            let wanted = query.to_lowercase();
            let rows = items
                .iter()
                .filter(|item| kind != "videos" || matches(item, &wanted))
                .map(|item| row(&mut view, item, kind, false, player_first))
                .collect();
            let heading = match kind {
                "games" => "Categories",
                "videos" => "Videos",
                _ => "Live now",
            };
            sections.push(shared::group(layout, heading, "", rows));
        }
    }
    let (title, hint) = match kind {
        "games" => ("Search Games".to_owned(), "Search games and categories"),
        "following" => ("Followed Channels".to_owned(), "Filter by channel, category or title"),
        "videos" => (format!("Videos of {}", ui::text(&screen["owner"], "name")), "Filter the videos shown"),
        _ => ("Search Streams".to_owned(), "Search live channels"),
    };
    let nothing = match (kind, query.is_empty()) {
        ("following", true) => ("No followed channels", "Channels you follow on Twitch are listed here."),
        ("videos", true) => ("No videos", "This channel has none of this kind."),
        ("games", true) => ("Search a game", "Type a name to find its category."),
        (_, true) => ("Search Twitch", "Type a channel name, or what is being streamed."),
        _ => ("Nothing found", "Try other words."),
    };
    let page = Page { kind: layout, query, hint, back: stack.len() > 1, more };
    let trouble = Trouble::from_json(&screen["trouble"]);
    let mut root = page.root(&mut view, trouble.as_ref(), sections, nothing);
    match kind {
        "following" => root["props"]["isShowingDetail"] = json!(trouble.is_none()),
        "games" => {
            root["props"]["columns"] = 5.into();
            root["props"]["aspectRatio"] = "3/4".into();
            root["props"]["fit"] = "fill".into();
        }
        "videos" => {
            let sorts = [("all", "All Videos"), ("archive", "Past Broadcasts"), ("highlight", "Highlights"), ("upload", "Uploads")];
            root["props"]["searchBarAccessory"] = view.dropdown("Kind", ui::text(&screen, "sort"), "sort", sorts.into_iter());
        }
        _ => {}
    }
    shared::finish(view, state, &title, root)
}

// Streamlink

static BASE: OnceLock<ExtensionContext> = OnceLock::new();
static PLAYERS: Mutex<usize> = Mutex::const_new(0);

fn arguments(prefs: &Value, target: &str) -> Vec<String> {
    let quality = match ui::text(prefs, "quality") {
        known @ ("720p" | "480p" | "worst" | "audio_only") => known,
        _ => "best",
    };
    let mut args = vec![target.to_owned(), quality.to_owned()];
    if prefs["lowlatency"] == true {
        args.push("--twitch-low-latency".into());
    }
    let config = ui::text(prefs, "streamlinkConfig").trim();
    if !config.is_empty() {
        args.extend(["--config".into(), config.into()]);
    }
    args
}

/// The app starts extensions with a minimal environment. Streamlink needs these to find its
/// own configuration and an installed player.
#[cfg(windows)]
fn desktop_environment(command: &mut Command) {
    command.creation_flags(0x0800_0000);
    let system = std::env::var("SYSTEMROOT").unwrap_or_else(|_| "C:\\Windows".into());
    let drive = Path::new(&system).ancestors().last().unwrap_or(Path::new("C:\\")).to_owned();
    for (name, folder) in [
        ("APPDATA", dirs::config_dir()),
        ("LOCALAPPDATA", dirs::data_local_dir()),
        ("ProgramFiles", Some(drive.join("Program Files"))),
        ("ProgramFiles(x86)", Some(drive.join("Program Files (x86)"))),
        ("ProgramData", Some(drive.join("ProgramData"))),
    ] {
        if let (None, Some(folder)) = (std::env::var_os(name), folder) {
            command.env(name, folder);
        }
    }
}

/// An app opened from the Dock does not see the folders of Homebrew and pipx, neither for
/// Streamlink itself nor for the player that it looks for.
#[cfg(not(windows))]
fn desktop_environment(command: &mut Command) {
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    path.push(":/opt/homebrew/bin:/usr/local/bin");
    if let Some(home) = dirs::home_dir() {
        path.push(":");
        path.push(home.join(".local/bin"));
    }
    command.env("PATH", path);
}

/// The line of Streamlink's output that says what went wrong.
fn complaint(output: &str) -> String {
    let lines: Vec<&str> = output.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let chosen = lines.iter().rev().find(|line| line.to_lowercase().contains("error")).or(lines.last());
    let text = chosen.map(|line| shared::shorten(&ui::clean_line(line, 2_000), 200)).unwrap_or_default();
    if text.is_empty() { "Streamlink stopped without an explanation".into() } else { format!("Streamlink stopped: {text}") }
}

/// Starts Streamlink and gives it a few seconds to refuse. A player that is still running
/// then belongs to the extension process, which a background lease keeps alive.
async fn play(ctx: &ExtensionContext, prefs: &Value, target: &str) -> CoreResult {
    let (program, config) = (ui::text(prefs, "streamlink").trim(), ui::text(prefs, "streamlinkConfig").trim());
    if !program.is_empty() && !Path::new(program).is_file() {
        return Err("The Streamlink program set in the extension settings does not exist".into());
    }
    if !config.is_empty() && !Path::new(config).is_file() {
        return Err("The Streamlink configuration file set in the extension settings does not exist".into());
    }
    // A file instead of a pipe: Streamlink must not stall or fail when nobody reads.
    let prepare = || -> std::io::Result<_> {
        let log = tempfile::tempfile_in(&ctx.paths.temp_dir)?;
        Ok((log.try_clone()?, log.try_clone()?, log))
    };
    let (out, err, mut log) = prepare().map_err(|_| "Could not prepare the Streamlink log")?;
    let mut command = Command::new(if program.is_empty() { "streamlink" } else { program });
    command.args(arguments(prefs, target)).stdin(Stdio::null()).stdout(out).stderr(err).kill_on_drop(true);
    desktop_environment(&mut command);
    let mut child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            "Streamlink was not found. Install it, or choose the program in the extension settings."
        }
        _ => "Streamlink could not be started",
    })?;
    match tokio::time::timeout(GRACE, child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(sdk::no_view("Streamlink has finished")),
        Ok(_) => {
            let mut output = vec![];
            let _ = log.seek(SeekFrom::Start(0)).and_then(|_| log.take(64 * 1024).read_to_end(&mut output));
            Err(complaint(&String::from_utf8_lossy(&output)))
        }
        Err(_) => {
            keep_playing(child)?;
            Ok(sdk::no_view("Playing in Streamlink"))
        }
    }
}

fn keep_playing(mut child: Child) -> Result<(), String> {
    let base = BASE.get().ok_or("Streamlink could not be kept running")?;
    let ctx = base.clone();
    base.spawn(async move {
        {
            let mut players = PLAYERS.lock().await;
            *players += 1;
            if *players == 1 {
                let _ = ctx.host("host.background.retain", json!({"key": PLAYER, "durable": false, "data": {}})).await;
            }
        }
        let _ = child.wait().await;
        let mut players = PLAYERS.lock().await;
        *players -= 1;
        if *players == 0 {
            let _ = ctx.host("host.background.release", json!({"key": PLAYER})).await;
        }
    })
}

/// Streamlink takes the address without its scheme.
fn play_target(item: &Value) -> String {
    match ui::text(item, "type") {
        "video" => format!("twitch.tv/videos/{}", ui::text(item, "id")),
        _ => format!("twitch.tv/{}", ui::text(item, "login")),
    }
}

// Actions

async fn remember(ctx: &ExtensionContext, kind: String, item: &Value) -> Result<(), String> {
    if !matches!(kind.as_str(), "streams" | "games") {
        return Ok(());
    }
    let mut item = item.clone();
    // Only what stays true: the row must not claim later that the channel is live.
    if let Some(fields) = item.as_object_mut() {
        fields.retain(|key, _| matches!(key.as_str(), "type" | "id" | "login" | "name" | "game" | "picture"));
    }
    sdk::update_store(ctx, HISTORY, move |store| {
        let mut rows = list(&store[&kind]).to_vec();
        rows.retain(|row| row["id"] != item["id"]);
        rows.insert(0, item);
        rows.truncate(MAX_HISTORY);
        store[&kind] = json!(rows);
        Ok(())
    })
    .await
    .map(drop)
}

async fn invoke(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(render(ctx, payload, state).await);
    };
    let text = data.as_str().unwrap_or_default().to_owned();
    let screen = top(state).cloned().unwrap_or_default();
    let kind = ui::text(&screen, "kind").to_owned();
    let saved = sdk::read_store(ctx, HISTORY).await.unwrap_or_default();
    let item = list(&screen["items"])
        .iter()
        .chain(list(&saved[&kind]))
        .find(|item| item["id"] == data["id"] && item["type"] == data["type"])
        .cloned();
    match (verb.as_str(), item) {
        ("settings", _) => return shared::open_settings(ctx).await,
        ("copy", _) => return shared::copy(ctx, &text, "Copied").await,
        ("back", _) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|stack| stack.len() > 1) {
                stack.pop();
            }
        }
        ("refresh", _) => load(payload, state, false).await,
        ("sort", _) => {
            if let Some(screen) = top(state) {
                screen["sort"] = match ui::text(&payload["formValues"], "value") {
                    known @ ("archive" | "highlight" | "upload") => known,
                    _ => "all",
                }
                .into();
            }
            load(payload, state, false).await;
        }
        ("clear", _) => {
            if !shared::confirm(ctx, "Clear recents?", "The list of what you opened here is emptied.", "Clear").await? {
                return Ok(sdk::unchanged());
            }
            sdk::update_store(ctx, HISTORY, move |store| {
                store[&kind] = json!([]);
                Ok(())
            })
            .await?;
        }
        ("browse", Some(item)) => {
            ui::open_url(ctx, &address(&item)).await?;
            remember(ctx, kind, &item).await?;
            return Ok(sdk::unchanged());
        }
        ("chat", Some(item)) => {
            let link = format!("https://www.twitch.tv/popout/{}/chat?popout=", ui::text(&item, "login"));
            return ui::open_url(ctx, &link).await;
        }
        ("watch", Some(item)) => {
            let reply = play(ctx, &payload["preferences"], &play_target(&item)).await?;
            remember(ctx, kind, &item).await?;
            return Ok(reply);
        }
        ("videos", Some(item)) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(json!({"kind": "videos", "query": "", "sort": "all", "owner": item}));
            }
            load(payload, state, false).await;
        }
        ("forget", Some(item)) => {
            sdk::update_store(ctx, HISTORY, move |store| {
                let mut rows = list(&store[&kind]).to_vec();
                rows.retain(|row| row["id"] != item["id"]);
                store[&kind] = json!(rows);
                Ok(())
            })
            .await?;
        }
        _ => {}
    }
    Ok(render(ctx, payload, state).await)
}

// The tray menu

struct Live {
    tray: Tray,
    /// The settings the menu works with; `None` while it is off.
    prefs: Option<Value>,
    /// Changes with every start and stop, so that a slow answer from before is dropped.
    turn: u64,
    last: Got<Vec<Value>>,
    note: Option<String>,
    updated: String,
}

static MENU: Mutex<Live> = Mutex::const_new(Live {
    tray: Tray::new(LIVE),
    prefs: None,
    turn: 0,
    last: Ok(vec![]),
    note: None,
    updated: String::new(),
});

impl Live {
    async fn draw(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let (title, status) = match &self.last {
            Ok(rows) => (rows.len().to_string(), shared::count(rows.len() as u64, "followed channel live", "followed channels live")),
            Err(trouble) => ("!".into(), trouble.title.clone()),
        };
        let fixed = |id: &str, text: &str| json!({"id": id, "title": shared::menu_text(text), "enabled": false});
        let mut items = vec![fixed("status", &status)];
        if let Err(trouble) = &self.last {
            items.push(fixed("reason", &trouble.message));
        }
        if let Some(note) = &self.note {
            items.push(fixed("note", note));
        }
        for row in self.last.iter().flatten().take(40) {
            let viewers = row["viewers"].as_u64().map(shared::compact).unwrap_or_default();
            let text = [ui::text(row, "name"), ui::text(row, "game"), &viewers]
                .iter()
                .filter(|part| !part.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" - ");
            items.push(json!({"id": format!("watch:{}", ui::text(row, "login")), "title": shared::menu_text(&text)}));
        }
        items.extend([
            json!({"id": "line", "kind": "separator", "title": "-"}),
            json!({"id": "all", "title": "Show All Followed Channels", "commandName": "following"}),
            json!({"id": "refresh", "title": "Refresh Now"}),
            fixed("updated", &format!("Updated at {}", self.updated)),
            json!({"id": "remove", "title": "Remove This Menu"}),
        ]);
        self.tray.show(ctx, &title, &format!("Twitch: {status}"), items).await
    }
}

/// Asks Twitch without holding the menu, so that the menu stays usable meanwhile.
async fn update(ctx: &ExtensionContext) -> Result<(), String> {
    let (prefs, turn) = {
        let menu = MENU.lock().await;
        let Some(prefs) = menu.prefs.clone() else { return Ok(()) };
        (prefs, menu.turn)
    };
    let result = async {
        let auth = Auth::new(&json!({"preferences": prefs}))?;
        let me = auth.me().await?;
        auth.live(&me).await
    }
    .await;
    let mut menu = MENU.lock().await;
    if menu.turn != turn {
        return Ok(());
    }
    menu.last = result;
    menu.note = None;
    menu.updated = chrono::Local::now().format("%H:%M").to_string();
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

/// Refreshes the menu every ten minutes. It does nothing until the menu is switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let _ = BASE.set(ctx.clone());
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(shared::wait(600)).await;
            let _ = update(&background).await;
        }
    })
}

/// Tezbar restarted. The settings are not part of this call; the copy in the vault is.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != LIVE {
        return Err("Unknown background key".into());
    }
    activate(ctx, vault::load(ctx, LIVE).await.unwrap_or_else(|_| json!({}))).await?;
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
            vault::clear(ctx, LIVE).await
        }
        _ => {
            let Some(login) = action.strip_prefix("watch:") else { return Ok(()) };
            let (prefs, item) = {
                let menu = MENU.lock().await;
                let item = menu.last.iter().flatten().find(|row| row["login"] == login).cloned();
                (menu.prefs.clone().unwrap_or_default(), item)
            };
            let item = item.ok_or("This channel is no longer live")?;
            if prefs["primaryaction"] == "streamlink" {
                play(ctx, &prefs, &play_target(&item)).await.map(drop)
            } else {
                ui::open_url(ctx, &address(&item)).await.map(drop)
            }
        }
    }
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != LIVE {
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

async fn live(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    Auth::new(payload).map_err(|trouble| trouble.line())?;
    let names = ["clientId", "authorization", "primaryaction", "streamlink", "streamlinkConfig", "lowlatency", "quality"];
    let prefs: Value = names.iter().map(|name| ((*name).to_owned(), payload["preferences"][*name].clone())).collect();
    vault::save(ctx, LIVE, prefs.clone()).await?;
    activate(ctx, prefs).await?;
    let menu = MENU.lock().await;
    Ok(sdk::no_view(&match &menu.last {
        Err(trouble) => trouble.line(),
        Ok(rows) => format!(
            "{}. The list is in the {}.",
            shared::count(rows.len() as u64, "followed channel is live", "followed channels are live"),
            if cfg!(target_os = "macos") { "menu bar" } else { "system tray" }
        ),
    }))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            let kind = match command {
                "index" => "streams",
                "game" => "games",
                "following" => "following",
                "live" => return shared::told(live(ctx, payload).await),
                _ => return Ok(sdk::unchanged()),
            };
            state["stack"] = json!([{"kind": kind, "query": ""}]);
            load(payload, state, false).await;
        }
        "extension:search-text-changed" => {
            let query = ui::clean_line(ui::text(payload, "searchText"), 300);
            let Some(screen) = top(state) else { return Ok(sdk::unchanged()) };
            let changed = screen["query"] != query.as_str();
            screen["query"] = query.into();
            screen["shown"] = STEP.into();
            // These two lists are complete already: the text only filters them.
            let local = screen["kind"] == "following" || screen["kind"] == "videos";
            if !local && (changed || screen["trouble"].is_object()) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                load(payload, state, false).await;
            }
        }
        "extension:load-more" => {
            let Some(screen) = top(state) else { return Ok(sdk::unchanged()) };
            if screen["kind"] == "following" {
                screen["shown"] = (screen["shown"].as_u64().unwrap_or(STEP as u64) + STEP as u64).into();
            } else if screen["next"].is_string() {
                load(payload, state, true).await;
            } else {
                return Ok(sdk::unchanged());
            }
        }
        "extension:invoke-action" => return shared::told(invoke(ctx, payload, state).await),
        _ => return Ok(sdk::unchanged()),
    }
    Ok(render(ctx, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_lengths_read_like_a_clock() {
        for (raw, expected) in [("3h8m33s", "3:08:33"), ("21m3s", "21:03"), ("9s", "0:09"), ("1h", "1:00:00"), ("", ""), ("soon", "")] {
            assert_eq!(clock(raw), expected, "{raw}");
        }
        clock("99999999999999999999999h");
    }

    #[test]
    fn thumbnails_take_either_placeholder_style() {
        assert_eq!(sized("https://a.tv/x-{width}x{height}.jpg", 640, 360).as_deref(), Some("https://a.tv/x-640x360.jpg"));
        assert_eq!(sized("https://a.tv/x-%{width}x%{height}.jpg", 320, 180).as_deref(), Some("https://a.tv/x-320x180.jpg"));
        assert_eq!(sized("", 1, 1), None);
    }

    #[test]
    fn names_that_are_no_logins_are_refused() {
        assert_eq!(login(&json!({"l": "some_One1"}), "l").as_deref(), Some("some_One1"));
        for bad in ["", "a/b", "--config", "кино", "a b"] {
            assert!(login(&json!({"l": bad}), "l").is_none(), "{bad}");
        }
        assert!(video(&json!({"id": "12/../x"})).is_none());
    }

    #[test]
    fn streamlink_gets_separate_checked_arguments() {
        let prefs = json!({"quality": "best; calc", "lowlatency": true, "streamlinkConfig": "C:\\My Files\\a & b.conf"});
        assert_eq!(
            arguments(&prefs, "twitch.tv/one"),
            ["twitch.tv/one", "best", "--twitch-low-latency", "--config", "C:\\My Files\\a & b.conf"]
        );
        assert_eq!(arguments(&json!({"quality": "720p"}), "twitch.tv/one"), ["twitch.tv/one", "720p"]);
    }

    #[test]
    fn the_reason_streamlink_gave_is_picked_out() {
        assert_eq!(complaint("[cli][info] Found\nerror: No playable streams\n\n"), "Streamlink stopped: error: No playable streams");
        assert_eq!(complaint("only this"), "Streamlink stopped: only this");
        assert_eq!(complaint(" \n"), "Streamlink stopped without an explanation");
    }

    #[test]
    fn a_missing_or_prefixed_token_is_handled() {
        let with = |token: &str| Auth::new(&json!({"preferences": {"clientId": "id", "authorization": token}}));
        assert!(with(" ").is_err_and(|t| t.setup));
        assert_eq!(with("Bearer abc").unwrap().token, "abc");
        assert_eq!(with("oauth:abc").unwrap().token, "abc");
    }
}
