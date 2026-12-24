//! YouTube: searches through the official Data API with the user's own key, and browser
//! searches that need no key. A search costs 100 of the key's 10,000 daily units, so pages
//! are loaded on demand and answers are reused for ten minutes.
use crate::shared::{self, group, label, list, pref, Got, Page, Trouble};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://www.googleapis.com/youtube/v3/";
const SUGGEST: &str = "https://suggestqueries.google.com/complete/search?ds=yt&client=chrome&oe=utf-8&q=";
const LIBRARY: &str = "library";
const PAGE_SIZE: &str = "50";
const MAX_ROWS: usize = 150;
const MAX_PINNED: usize = 60;
const MAX_RECENT: usize = 24;
const MAX_HISTORY: usize = 50;
const FRESH: Duration = Duration::from_secs(600);

/// What a screen lists. The same words name the pinned and recent lists in the store.
fn bucket(kind: &str) -> &'static str {
    match kind {
        "live" => "live",
        "channels" | "channel" => "channels",
        _ => "videos",
    }
}

fn orders(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "videos" | "live" => &[
            ("relevance", "Relevance"),
            ("date", "Newest"),
            ("viewCount", "Most Viewed"),
            ("rating", "Highest Rated"),
        ],
        "channels" => &[
            ("relevance", "Relevance"),
            ("date", "Newest"),
            ("viewCount", "Most Viewed"),
            ("videoCount", "Most Videos"),
        ],
        _ => &[],
    }
}

fn watch_url(item: &Value) -> String {
    let id = encode_component(ui::text(item, "id"));
    match ui::text(item, "type") {
        "channel" => format!("https://www.youtube.com/channel/{id}"),
        _ => format!("https://www.youtube.com/watch?v={id}"),
    }
}

fn results_url(text: &str) -> String {
    format!("https://www.youtube.com/results?search_query={}", encode_component(text))
}

/// `PT1H2M3S` as `1:02:03`. A live stream has no length yet and gives an empty text.
fn length(iso: &str) -> String {
    let (mut seconds, mut number) = (0u64, 0u64);
    for c in iso.chars() {
        if let Some(digit) = c.to_digit(10) {
            number = number.saturating_mul(10).saturating_add(digit.into());
            continue;
        }
        let unit = match c {
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3_600,
            'M' => 60,
            'S' => 1,
            _ => 0,
        };
        seconds = seconds.saturating_add(number.saturating_mul(unit));
        number = 0;
    }
    match (seconds / 3_600, seconds / 60 % 60, seconds % 60) {
        (0, 0, 0) => String::new(),
        (0, m, s) => format!("{m}:{s:02}"),
        (h, m, s) => format!("{h}:{m:02}:{s:02}"),
    }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn thumbnail(snippet: &Value) -> &str {
    ["medium", "high", "standard", "default"]
        .iter()
        .map(|size| ui::text(&snippet["thumbnails"][size], "url"))
        .find(|url| !url.is_empty())
        .unwrap_or_default()
}

fn video(raw: &Value) -> Option<Value> {
    let (snippet, stats) = (&raw["snippet"], &raw["statistics"]);
    let live = ui::text(snippet, "liveBroadcastContent") == "live";
    Some(json!({
        "type": if live { "live" } else { "video" },
        "id": raw["id"].as_str()?,
        "title": ui::clean_line(ui::text(snippet, "title"), 500),
        "about": ui::bounded(ui::text(snippet, "description"), 5_000),
        "thumb": shared::picture(thumbnail(snippet)),
        "published": ui::text(snippet, "publishedAt"),
        "channelId": ui::text(snippet, "channelId"),
        "channel": ui::clean_line(ui::text(snippet, "channelTitle"), 300),
        "views": number(&stats["viewCount"]),
        "likes": number(&stats["likeCount"]),
        "comments": number(&stats["commentCount"]),
        "watching": number(&raw["liveStreamingDetails"]["concurrentViewers"]),
        "length": length(ui::text(&raw["contentDetails"], "duration")),
    }))
}

fn channel(raw: &Value) -> Option<Value> {
    let (snippet, stats) = (&raw["snippet"], &raw["statistics"]);
    let hidden = stats["hiddenSubscriberCount"] == true;
    Some(json!({
        "type": "channel",
        "id": raw["id"].as_str()?,
        "title": ui::clean_line(ui::text(snippet, "title"), 500),
        "about": ui::bounded(ui::text(snippet, "description"), 5_000),
        "thumb": shared::picture(thumbnail(snippet)),
        "published": ui::text(snippet, "publishedAt"),
        "subscribers": if hidden { None } else { number(&stats["subscriberCount"]) },
        "videos": number(&stats["videoCount"]),
        "views": number(&stats["viewCount"]),
        "uploads": ui::text(&raw["contentDetails"]["relatedPlaylists"], "uploads"),
    }))
}

fn explain(status: u16, body: &Value) -> Trouble {
    let error = &body["error"];
    let mut reasons: Vec<&str> = list(&error["errors"]).iter().map(|e| ui::text(e, "reason")).collect();
    reasons.extend(list(&error["details"]).iter().map(|d| ui::text(d, "reason")));
    let has = |wanted: &[&str]| reasons.iter().any(|reason| wanted.contains(reason));
    if has(&["quotaExceeded", "dailyLimitExceeded"]) {
        return Trouble::new(
            "Today's YouTube quota is used up",
            "Google gives each API key a daily allowance, and a search costs 100 of its 10,000 units. \
             It is refilled at midnight Pacific Time. Quick Search needs no key and still works.",
        );
    }
    if has(&["rateLimitExceeded", "userRateLimitExceeded", "RATE_LIMIT_EXCEEDED"]) {
        return Trouble::new("Too many requests", "YouTube asks for a short pause. Try again in a minute.");
    }
    if has(&["API_KEY_INVALID", "keyInvalid", "keyExpired"]) {
        return Trouble::setup("The API key does not work", "Google does not accept it. Check the key in the extension settings.");
    }
    if has(&["accessNotConfigured", "SERVICE_DISABLED", "API_KEY_SERVICE_BLOCKED"]) {
        return Trouble::setup(
            "This key cannot use YouTube",
            "Turn on YouTube Data API v3 for the key's project in Google Cloud, then try again.",
        );
    }
    if has(&["ipRefererBlocked", "API_KEY_HTTP_REFERRER_BLOCKED", "API_KEY_IP_ADDRESS_BLOCKED"]) {
        return Trouble::setup("This key is restricted", "Its settings in Google Cloud do not allow use from this computer.");
    }
    shared::refused(status)
}

async fn api(key: &str, resource: &str, params: &[(&str, &str)]) -> Got<Value> {
    let query: Vec<String> = params
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{name}={}", encode_component(value)))
        .collect();
    // The key travels in a header, so it is in no address.
    let reply = web::Request::get(format!("{API}{resource}?{}", query.join("&")))
        .header("X-Goog-Api-Key", key)
        .send()
        .await?;
    if !reply.ok() {
        return Err(explain(reply.status, &reply.json().unwrap_or_default()));
    }
    let body = reply.json()?;
    if !body["items"].is_array() {
        return Err("YouTube sent an answer in an unknown format".into());
    }
    Ok(body)
}

/// Full details for `ids`, in the order of `ids`. Costs one unit for up to fifty.
async fn details(key: &str, channels: bool, ids: &[String]) -> Got<Vec<Value>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let (resource, part) = if channels {
        ("channels", "snippet,statistics,contentDetails")
    } else {
        ("videos", "snippet,statistics,contentDetails,liveStreamingDetails")
    };
    let body = api(key, resource, &[("part", part), ("id", &ids.join(",")), ("maxResults", PAGE_SIZE)]).await?;
    let mut found: HashMap<String, Value> = list(&body["items"])
        .iter()
        .filter_map(if channels { channel } else { video })
        .map(|item| (ui::text(&item, "id").to_owned(), item))
        .collect();
    Ok(ids.iter().filter_map(|id| found.remove(id)).collect())
}

type Rows = (Vec<Value>, Option<String>);

async fn fetch(key: &str, screen: &Value, page: &str) -> Got<Rows> {
    let (kind, query) = (ui::text(screen, "kind"), ui::text(screen, "query"));
    let next = |body: &Value| body["nextPageToken"].as_str().map(str::to_owned);
    if kind == "popular" {
        let part = "snippet,statistics,contentDetails";
        let body = api(key, "videos", &[("part", part), ("chart", "mostPopular"), ("maxResults", PAGE_SIZE), ("pageToken", page)]).await?;
        return Ok((list(&body["items"]).iter().filter_map(video).collect(), next(&body)));
    }
    if query.is_empty() {
        if kind != "uploads" {
            return Ok((vec![], None));
        }
        let playlist = ui::text(&screen["owner"], "uploads");
        let params = [("part", "contentDetails"), ("playlistId", playlist), ("maxResults", PAGE_SIZE), ("pageToken", page)];
        let body = match api(key, "playlistItems", &params).await {
            // A channel that never uploaded has a playlist id, but no playlist.
            Err(trouble) if trouble == shared::refused(404) => return Ok((vec![], None)),
            other => other?,
        };
        let ids: Vec<String> = list(&body["items"])
            .iter()
            .filter_map(|item| item["contentDetails"]["videoId"].as_str().map(str::to_owned))
            .collect();
        return Ok((details(key, false, &ids).await?, next(&body)));
    }
    let channels = kind == "channels";
    // The API's own viewCount order drops good matches: take the relevant ones and sort here.
    let order = match ui::text(screen, "order") {
        "viewCount" | "" => "relevance",
        other => other,
    };
    let params = [
        ("part", "id"),
        ("type", if channels { "channel" } else { "video" }),
        ("eventType", if kind == "live" { "live" } else { "" }),
        ("channelId", ui::text(&screen["owner"], "id")),
        ("order", order),
        ("maxResults", PAGE_SIZE),
        ("q", query),
        ("pageToken", page),
    ];
    let body = api(key, "search", &params).await?;
    let field = if channels { "channelId" } else { "videoId" };
    let mut ids: Vec<String> = vec![];
    for item in list(&body["items"]) {
        match item["id"][field].as_str() {
            Some(id) if !ids.iter().any(|known| known == id) => ids.push(id.to_owned()),
            _ => {}
        }
    }
    Ok((details(key, channels, &ids).await?, next(&body)))
}

static CACHE: Mutex<Option<HashMap<String, (Instant, Rows)>>> = Mutex::new(None);

async fn cached(key: &str, screen: &Value, page: &str, reuse: bool) -> Got<Rows> {
    let name = json!([screen["kind"], screen["query"], screen["order"], screen["owner"]["id"], page]).to_string();
    if reuse {
        if let Ok(mut guard) = CACHE.lock() {
            let cache = guard.get_or_insert_default();
            cache.retain(|_, (at, _)| at.elapsed() < FRESH);
            if let Some((_, rows)) = cache.get(&name) {
                return Ok(rows.clone());
            }
        }
    }
    let rows = fetch(key, screen, page).await?;
    if let Ok(mut guard) = CACHE.lock() {
        let cache = guard.get_or_insert_default();
        if cache.len() >= 40 {
            cache.clear();
        }
        cache.insert(name, (Instant::now(), rows.clone()));
    }
    Ok(rows)
}

fn api_key(payload: &Value) -> Got<&str> {
    match pref(payload, "apikey") {
        "" => Err(Trouble::setup(
            "Add your YouTube API key",
            "Create a key for YouTube Data API v3 in Google Cloud and enter it in the extension settings. \
             Quick Search needs no key.",
        )),
        key => Ok(key),
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Load {
    First,
    Again,
    More,
}

/// Fills the screen, or notes on it why that failed.
async fn load(payload: &Value, screen: &mut Value, how: Load) {
    let page = if how == Load::More { ui::text(screen, "next").to_owned() } else { String::new() };
    let result = match api_key(payload) {
        Ok(key) => cached(key, screen, &page, how != Load::Again).await,
        Err(trouble) => Err(trouble),
    };
    let mut items = match how {
        Load::More => list(&screen["items"]).to_vec(),
        _ => vec![],
    };
    match result {
        Ok((rows, next)) => {
            for row in rows {
                if items.len() < MAX_ROWS && !items.iter().any(|known| known["id"] == row["id"]) {
                    items.push(row);
                }
            }
            if screen["order"] == "viewCount" && screen["query"] != "" {
                items.sort_by_key(|item| std::cmp::Reverse(item["views"].as_u64()));
            }
            screen["next"] = json!(next.filter(|_| items.len() < MAX_ROWS));
            screen["trouble"] = Value::Null;
        }
        Err(trouble) => {
            screen["next"] = Value::Null;
            screen["trouble"] = trouble.to_json();
        }
    }
    screen["items"] = json!(items);
}

async fn library(ctx: &ExtensionContext) -> Value {
    sdk::read_store(ctx, LIBRARY).await.unwrap_or_else(|_| json!({}))
}

/// Puts `item` first in one of the lists of `bucket`, without doubling it.
async fn keep(ctx: &ExtensionContext, part: &'static str, max: usize, mut item: Value) -> Result<(), String> {
    let bucket = bucket(ui::text(&item, "type"));
    item["about"] = ui::bounded(ui::text(&item, "about"), 1_000).into();
    sdk::update_store(ctx, LIBRARY, move |store| {
        let mut rows = list(&store[bucket][part]).to_vec();
        rows.retain(|row| row["id"] != item["id"]);
        rows.insert(0, item);
        rows.truncate(max);
        if !store[bucket].is_object() {
            store[bucket] = json!({});
        }
        store[bucket][part] = json!(rows);
        Ok(())
    })
    .await
    .map(drop)
}

/// Removes one id from a list, or empties it when `id` is `None`.
async fn drop_from(ctx: &ExtensionContext, bucket: &'static str, part: &'static str, id: Option<String>) -> Result<(), String> {
    sdk::update_store(ctx, LIBRARY, move |store| {
        let mut rows = list(&store[bucket][part]).to_vec();
        rows.retain(|row| id.as_deref().is_some_and(|id| row["id"] != id));
        if store[bucket].is_object() {
            store[bucket][part] = json!(rows);
        }
        Ok(())
    })
    .await
    .map(drop)
}

/// A row knows only its id: the item itself is on a screen or in the library.
fn find(state: &Value, library: &Value, data: &Value) -> Option<Value> {
    let (id, kind) = (&data["id"], bucket(ui::text(data, "type")));
    let same = |item: &&Value| item["id"] == *id && bucket(ui::text(item, "type")) == kind;
    list(&state["stack"])
        .iter()
        .rev()
        .flat_map(|screen| list(&screen["items"]).iter().chain([&screen["item"], &screen["owner"]]))
        .chain(list(&library[kind]["pinned"]))
        .chain(list(&library[kind]["recent"]))
        .find(same)
        .cloned()
}

struct Look {
    kind: &'static str,
    columns: usize,
    browser_first: bool,
}

impl Look {
    fn new(payload: &Value) -> Self {
        Self {
            kind: if pref(payload, "view") == "list" { "List" } else { "Grid" },
            columns: pref(payload, "griditemsize").parse().ok().filter(|n| (2..=8).contains(n)).unwrap_or(5),
            browser_first: pref(payload, "primaryaction") == "browser",
        }
    }
}

fn item_actions(view: &mut ui::View, item: &Value, library: &Value, on_detail: bool, browser_first: bool) -> Vec<String> {
    let kind = ui::text(item, "type");
    let is_channel = kind == "channel";
    let data = json!({"id": item["id"], "type": kind});
    let mut ids = vec![view.action(
        if is_channel { "Open Channel in Browser" } else { "Open Video in Browser" },
        "browse",
        data.clone(),
    )];
    if !on_detail {
        let show = view.action("Show Details", "detail", data.clone());
        ids.insert(usize::from(browser_first), show);
    }
    if is_channel {
        ids.push(view.action("Browse Channel Videos", "uploads", data.clone()));
    } else {
        ids.push(view.action("Show Channel", "channel", data.clone()));
        if cfg!(target_os = "macos") {
            ids.push(view.action("Open in IINA", "iina", data.clone()));
        }
    }
    ids.push(view.action(if is_channel { "Copy Channel URL" } else { "Copy Video URL" }, "copy", watch_url(item)));
    let pinned = list(&library[bucket(kind)]["pinned"]).iter().any(|row| row["id"] == item["id"]);
    ids.push(if pinned { view.action("Unpin", "unpin", data) } else { view.action("Pin", "pin", data) });
    ids
}

fn item_row(view: &mut ui::View, item: &Value, library: &Value, look: &Look, place: &str) -> Value {
    let mut ids = item_actions(view, item, library, false, look.browser_first);
    let kind = ui::text(item, "type");
    if place == "recent" {
        ids.push(view.action("Remove from Recents", "forget", json!({"id": item["id"], "type": kind})));
        ids.push(view.action("Clear Recents", "clear-recent", bucket(kind)));
    }
    let views = item["views"].as_u64().map(|n| format!("{} views", shared::compact(n)));
    let (subtitle, facts) = if kind == "channel" {
        let subscribers = item["subscribers"].as_u64().map(|n| format!("{} subscribers", shared::compact(n)));
        (subscribers.unwrap_or_default(), vec![item["videos"].as_u64().map(|n| shared::count(n, "video", "videos"))])
    } else {
        let watching = item["watching"].as_u64().map(|n| format!("{} watching", shared::compact(n)));
        let live = (kind == "live").then(|| watching.unwrap_or_else(|| "Live".into()));
        let age = shared::ago_text(ui::text(item, "published"), Utc::now());
        let length = ui::text(item, "length").to_owned();
        (ui::text(item, "channel").to_owned(), vec![live.or(views), Some(age), Some(length)])
    };
    let facts: Vec<String> = facts.into_iter().flatten().filter(|text| !text.is_empty()).collect();
    let picture = match ui::text(item, "thumb") {
        "" => json!("Video"),
        url => json!({"source": url}),
    };
    let id = format!("{place}-{}", ui::text(item, "id"));
    if look.kind == "Grid" {
        let mut line = facts;
        line.insert(0, subtitle);
        line.retain(|text| !text.is_empty());
        ui::node(
            "Grid.Item",
            json!({"id": id, "title": item["title"], "subtitle": line.join(" \u{b7} "), "content": picture, "actionIds": ids}),
            vec![],
        )
    } else {
        let mut row = ui::list_item(&id, ui::text(item, "title"), &subtitle, None, ids);
        row["props"]["icon"] = picture;
        row["props"]["accessories"] = facts.iter().map(|text| json!({"text": text})).collect();
        row
    }
}

fn detail_view(view: &mut ui::View, screen: &Value, library: &Value) -> Value {
    let item = &screen["item"];
    let mut ids = item_actions(view, item, library, true, true);
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(ui::text(item, "title")));
    if let Some(trouble) = Trouble::from_json(&screen["trouble"]) {
        markdown.push_str(&format!("**Could not refresh.** {}\n\n", ui::escape_markdown(&trouble.message)));
    }
    if let Some(picture) = shared::picture(ui::text(item, "thumb")) {
        markdown.push_str(&format!("![]({picture})\n\n"));
    }
    // Each line of a description stands alone; Markdown would join them.
    markdown.push_str(&ui::escape_markdown(ui::text(item, "about")).replace('\n', "  \n"));
    let is_channel = item["type"] == "channel";
    let mut rows = vec![];
    let mut fact = |title: &str, text: Option<String>| {
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            rows.push(label("Detail", title, text));
        }
    };
    let full = |name: &str| item[name].as_u64().map(shared::thousands);
    fact("Channel", item["channel"].as_str().map(str::to_owned));
    fact("Watching Now", full("watching"));
    fact("Subscribers", full("subscribers"));
    fact("Videos", full("videos"));
    fact("Views", full("views"));
    fact("Likes", full("likes"));
    fact("Comments", full("comments"));
    fact("Length", item["length"].as_str().map(str::to_owned));
    fact(if is_channel { "Created" } else { "Published" }, Some(shared::day(ui::text(item, "published"))));
    let mut root = ui::node(
        "Detail",
        json!({"markdown": markdown, "actionIds": ids, "backActionId": view.callback("back", Value::Null)}),
        vec![],
    );
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    root
}

async fn render(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let library = library(ctx).await;
    let stack = list(&state["stack"]);
    let screen = stack.last().cloned().unwrap_or_default();
    let (kind, query) = (ui::text(&screen, "kind"), ui::text(&screen, "query"));
    let mut view = ui::View::default();
    if matches!(kind, "video" | "channel") {
        let root = detail_view(&mut view, &screen, &library);
        return shared::finish(view, state, ui::text(&screen["item"], "title"), root);
    }
    let look = Look::new(payload);
    let mut sections = vec![];
    if query.is_empty() && !orders(kind).is_empty() {
        let saved = &library[bucket(kind)];
        let recent = shared::flag(payload, if kind == "channels" { "showRecentChannels" } else { "showRecentVideos" });
        for (part, heading, limit) in [
            ("pinned", "Pinned", MAX_PINNED),
            ("recent", "Recent", if recent { look.columns * 2 } else { 0 }),
        ] {
            let rows = list(&saved[part])
                .iter()
                .take(limit)
                .map(|item| item_row(&mut view, item, &library, &look, part))
                .collect();
            sections.push(group(look.kind, heading, "", rows));
        }
    }
    let rows: Vec<Value> =
        list(&screen["items"]).iter().map(|item| item_row(&mut view, item, &library, &look, "result")).collect();
    let (title, heading, hint) = match kind {
        "popular" => ("Popular Videos".into(), "Popular now", ""),
        "live" => ("Search Live Streams".into(), "Live now", "Search live streams"),
        "channels" => ("Search Channels".into(), "Channels", "Search channels"),
        "uploads" => {
            let owner = ui::text(&screen["owner"], "title").to_owned();
            (owner, if query.is_empty() { "Latest uploads" } else { "Videos" }, "Search this channel")
        }
        _ => ("Search Videos".into(), "Videos", "Search videos"),
    };
    let shown = if rows.is_empty() { String::new() } else { rows.len().to_string() };
    sections.push(group(look.kind, heading, &shown, rows));
    let nothing = match (kind, query.is_empty()) {
        ("popular", _) => ("No popular videos", "YouTube lists none right now."),
        ("uploads", true) => ("No videos", "This channel has no public uploads."),
        (_, true) => ("Search YouTube", "Type to search. What you pin or open is listed here."),
        _ => ("Nothing found", "Try other words."),
    };
    let page = Page { kind: look.kind, query, hint, back: stack.len() > 1, more: screen["next"].is_string() };
    let trouble = Trouble::from_json(&screen["trouble"]);
    let mut root = page.root(&mut view, trouble.as_ref(), sections, nothing);
    if look.kind == "Grid" {
        root["props"]["columns"] = look.columns.into();
        root["props"]["aspectRatio"] = if kind == "channels" { "1" } else { "16/9" }.into();
        root["props"]["fit"] = "fill".into();
    }
    if !orders(kind).is_empty() {
        let order = ui::text(&screen, "order");
        root["props"]["searchBarAccessory"] = view.dropdown("Sort by", order, "order", orders(kind).iter().copied());
    }
    if kind == "popular" {
        // One fixed list: typing filters it here in the app.
        root["props"]["__hasServerSearch"] = false.into();
        root["props"]["filtering"] = true.into();
    }
    shared::finish(view, state, &title, root)
}

fn top(state: &mut Value) -> Option<&mut Value> {
    state["stack"].as_array_mut()?.last_mut()
}

fn push(state: &mut Value, screen: Value) {
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.push(screen);
    }
}

/// Works on a copy of the top screen, because loading needs the rest of `state` untouched.
async fn reload(payload: &Value, state: &mut Value, how: Load) {
    let Some(mut screen) = top(state).cloned() else { return };
    if screen["item"].is_object() {
        let is_channel = screen["item"]["type"] == "channel";
        let result = match (api_key(payload), screen["item"]["id"].as_str()) {
            (Ok(key), Some(id)) => details(key, is_channel, &[id.to_owned()]).await,
            (Err(trouble), _) => Err(trouble),
            _ => Ok(vec![]),
        };
        match result.map(|mut found| found.pop()) {
            Ok(Some(item)) => {
                screen["item"] = item;
                screen["trouble"] = Value::Null;
            }
            Ok(None) => screen["trouble"] = Trouble::from("It is no longer available on YouTube.").to_json(),
            Err(trouble) => screen["trouble"] = trouble.to_json(),
        }
    } else {
        load(payload, &mut screen, how).await;
    }
    if let Some(slot) = top(state) {
        *slot = screen;
    }
}

async fn invoke(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(render(ctx, payload, state).await);
    };
    let text = data.as_str().unwrap_or_default();
    let item = find(state, &library(ctx).await, &data);
    match (verb.as_str(), item) {
        ("settings", _) => return shared::open_settings(ctx).await,
        ("copy", _) => return shared::copy(ctx, text, "Copied").await,
        ("back", _) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|stack| stack.len() > 1) {
                stack.pop();
            }
        }
        ("refresh", _) => reload(payload, state, Load::Again).await,
        ("order", _) => {
            let chosen = ui::text(&payload["formValues"], "value").to_owned();
            if let Some(screen) = top(state) {
                let kind = bucket(ui::text(screen, "kind"));
                if orders(kind).iter().any(|(value, _)| *value == chosen) {
                    screen["order"] = chosen.clone().into();
                    sdk::update_store(ctx, LIBRARY, move |store| {
                        if !store["order"].is_object() {
                            store["order"] = json!({});
                        }
                        store["order"][kind] = chosen.into();
                        Ok(())
                    })
                    .await?;
                }
            }
            reload(payload, state, Load::First).await;
        }
        ("clear-recent", _) => {
            let kind = bucket(text);
            let message = "The list of videos or channels you opened here is emptied. Pinned entries stay.";
            if !shared::confirm(ctx, "Clear recents?", message, "Clear").await? {
                return Ok(sdk::unchanged());
            }
            drop_from(ctx, kind, "recent", None).await?;
        }
        ("detail", Some(item)) => {
            keep(ctx, "recent", MAX_RECENT, item.clone()).await?;
            let kind = if item["type"] == "channel" { "channel" } else { "video" };
            push(state, json!({"kind": kind, "item": item}));
        }
        ("browse", Some(item)) => {
            ui::open_url(ctx, &watch_url(&item)).await?;
            keep(ctx, "recent", MAX_RECENT, item).await?;
            return Ok(sdk::unchanged());
        }
        ("iina", Some(item)) => {
            let target = json!({"path": watch_url(&item), "appPath": "/Applications/IINA.app"});
            ui::checked(ctx.host("host.shell.openWithApp", target).await?, "Tezbar could not open IINA")?;
            return Ok(sdk::unchanged());
        }
        ("channel", Some(item)) => {
            let id = ui::text(&item, "channelId").to_owned();
            let key = api_key(payload).map_err(|trouble| trouble.line())?;
            let found = details(key, true, &[id]).await.map_err(|trouble| trouble.line())?;
            let channel = found.into_iter().next().ok_or("This channel is no longer on YouTube")?;
            push(state, json!({"kind": "channel", "item": channel}));
        }
        ("uploads", Some(item)) => {
            push(state, json!({"kind": "uploads", "query": "", "owner": item}));
            reload(payload, state, Load::First).await;
        }
        ("pin", Some(item)) => keep(ctx, "pinned", MAX_PINNED, item).await?,
        ("unpin", Some(item)) => {
            let id = ui::text(&item, "id").to_owned();
            drop_from(ctx, bucket(ui::text(&item, "type")), "pinned", Some(id)).await?;
        }
        ("forget", Some(item)) => {
            let id = ui::text(&item, "id").to_owned();
            drop_from(ctx, bucket(ui::text(&item, "type")), "recent", Some(id)).await?;
        }
        _ => {}
    }
    Ok(render(ctx, payload, state).await)
}

fn typed(raw: &str) -> String {
    ui::clean_line(raw, 500)
}

/// What a launch brings along: the command's argument, or the text another command passed on.
fn opening_query(payload: &Value) -> String {
    [&payload["argumentValues"]["query"], &payload["launchContext"]["searchText"], &payload["searchText"]]
        .iter()
        .filter_map(|value| value.as_str())
        .map(typed)
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

// Quick Search: the browser does the searching, so none of this needs a key.

fn suggestions(body: &Value) -> Vec<Value> {
    let (texts, titles) = (list(&body[1]), list(&body[2]));
    let kinds = list(&body[4]["google:suggesttype"]);
    texts
        .iter()
        .enumerate()
        .filter_map(|(index, text)| {
            let text = typed(text.as_str()?);
            let link = (kinds.get(index).and_then(Value::as_str) == Some("NAVIGATION"))
                .then(|| web::safe_link(&text))
                .flatten();
            let title = titles.get(index).and_then(Value::as_str).map(typed).filter(|t| link.is_some() && !t.is_empty());
            (!text.is_empty()).then(|| json!({"title": title.unwrap_or_else(|| text.clone()), "text": text, "link": link}))
        })
        .take(20)
        .collect()
}

async fn suggest(payload: &Value, state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["suggestions"] = json!([]);
    if query.is_empty() || !shared::flag(payload, "showSuggestions") {
        return;
    }
    // Suggestions are an extra. Without them the typed text can still be searched.
    let request = web::Request::get(format!("{SUGGEST}{}", encode_component(&query))).timeout(5);
    if let Ok(body) = request.json().await {
        let mut rows = suggestions(&body);
        rows.retain(|row| ui::text(row, "text").to_lowercase() != query.to_lowercase());
        state["suggestions"] = json!(rows);
    }
}

async fn quick_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let store = library(ctx).await;
    let mut view = ui::View::default();
    let mut row = |id: String, title: &str, text: &str, link: Option<&str>, icon: &str, saved: bool| {
        let url = link.map_or_else(|| results_url(text), str::to_owned);
        let mut ids = vec![
            view.action(
                if link.is_some() { "Open in Browser" } else { "Search YouTube" },
                "go",
                json!({"text": text, "link": link}),
            ),
            view.action("Use as Search Text", "use", text),
            view.action("Copy URL", "copy", url),
            view.action("Copy Text", "copy", text),
        ];
        if saved {
            ids.push(view.action("Remove from History", "forget", text));
            ids.push(view.action("Clear Search History", "clear", Value::Null));
        }
        let mut item = ui::list_item(&id, title, link.unwrap_or_default(), None, ids);
        item["props"]["icon"] = icon.into();
        item
    };
    let mut sections = vec![];
    if !query.is_empty() {
        sections.push(ui::section("Search", vec![row("typed".into(), &query, &query, None, "MagnifyingGlass", false)]));
    }
    if shared::flag(payload, "rememberSearchHistory") {
        let wanted = query.to_lowercase();
        let rows = list(&store["history"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| text.to_lowercase().contains(&wanted) && text.to_lowercase() != wanted)
            .enumerate()
            .map(|(index, text)| row(format!("history-{index}"), text, text, None, "Clock", true))
            .collect();
        sections.push(ui::section("Earlier searches", rows));
    }
    let rows = list(&state["suggestions"])
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let icon = if entry["link"].is_string() { "Link" } else { "MagnifyingGlass" };
            row(format!("suggestion-{index}"), ui::text(entry, "title"), ui::text(entry, "text"), entry["link"].as_str(), icon, false)
        })
        .collect();
    sections.push(ui::section("Suggestions", rows));
    let page = Page { kind: "List", query: &query, hint: "Search YouTube in your browser", back: false, more: false };
    let nothing = ("Search YouTube", "Type what you are looking for. The results open in your browser.");
    let root = page.root(&mut view, None, sections, nothing);
    shared::finish(view, state, "Quick Search", root)
}

async fn remember(ctx: &ExtensionContext, payload: &Value, text: &str) -> Result<(), String> {
    if !shared::flag(payload, "rememberSearchHistory") {
        return Ok(());
    }
    let text = text.to_owned();
    sdk::update_store(ctx, LIBRARY, move |store| {
        let mut rows = list(&store["history"]).to_vec();
        rows.retain(|row| row.as_str().is_some_and(|known| known.to_lowercase() != text.to_lowercase()));
        rows.insert(0, text.into());
        rows.truncate(MAX_HISTORY);
        store["history"] = json!(rows);
        Ok(())
    })
    .await
    .map(drop)
}

async fn quick(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["query"] = opening_query(payload).into();
            suggest(payload, state).await;
        }
        "extension:search-text-changed" => {
            state["query"] = typed(ui::text(payload, "searchText")).into();
            tokio::time::sleep(Duration::from_millis(150)).await;
            suggest(payload, state).await;
        }
        "extension:invoke-action" => {
            let route = ui::route(state, payload);
            let (verb, data) = route.unwrap_or_default();
            let text = data.as_str().unwrap_or_default().to_owned();
            match verb.as_str() {
                "go" => {
                    let text = ui::text(&data, "text");
                    let link = data["link"].as_str();
                    ui::open_url(ctx, link.unwrap_or(&results_url(text))).await?;
                    shared::hide_window(ctx).await;
                    // A suggested address is not something to search for again.
                    if link.is_none() {
                        remember(ctx, payload, text).await?;
                    }
                    return Ok(sdk::unchanged());
                }
                "use" => {
                    // The app fills its search field only when a command opens.
                    let launch = json!({"commandName": "quick-search", "launchContext": {"searchText": text}});
                    ctx.host("host.window.launchCommand", launch).await?;
                    return Ok(sdk::unchanged());
                }
                "copy" => return shared::copy(ctx, &text, "Copied").await,
                "forget" => {
                    sdk::update_store(ctx, LIBRARY, move |store| {
                        let mut rows = list(&store["history"]).to_vec();
                        rows.retain(|row| *row != text);
                        store["history"] = json!(rows);
                        Ok(())
                    })
                    .await?;
                }
                "clear" => {
                    let message = "All searches kept on this computer are removed.";
                    if !shared::confirm(ctx, "Clear the search history?", message, "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    sdk::update_store(ctx, LIBRARY, |store| {
                        store["history"] = json!([]);
                        Ok(())
                    })
                    .await?;
                }
                "refresh" => suggest(payload, state).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(quick_view(ctx, payload, state).await)
}

async fn search_selection(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let mut text = typed(&shared::selected_text(ctx).await);
    let fallback = shared::flag(payload, "useClipboardFallback");
    if text.is_empty() && fallback {
        text = typed(&shared::clipboard_text(ctx).await?);
    }
    if text.is_empty() {
        return Ok(sdk::no_view(if fallback {
            "No text is selected, and the clipboard has none either"
        } else {
            "No text is selected"
        }));
    }
    ui::open_url(ctx, &results_url(&text)).await?;
    shared::hide_window(ctx).await;
    remember(ctx, payload, &text).await?;
    Ok(sdk::no_view("Searching YouTube in your browser"))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match command {
        "quick-search" => return shared::told(quick(ctx, op, payload, state).await),
        "search-selected-text" if op == "extension:run-command" => {
            return shared::told(search_selection(ctx, payload).await);
        }
        _ => {}
    }
    let how = match op {
        "extension:run-command" => {
            let kind = match command {
                "search-videos" => "videos",
                "search-channel" => "channels",
                "search-live" => "live",
                "popular-videos" => "popular",
                _ => return Ok(sdk::unchanged()),
            };
            let saved = library(ctx).await;
            let order = orders(kind)
                .iter()
                .map(|(value, _)| *value)
                .find(|value| saved["order"][kind] == *value)
                .unwrap_or("relevance");
            state["stack"] = json!([{"kind": kind, "query": opening_query(payload), "order": order}]);
            Load::First
        }
        "extension:search-text-changed" => {
            let query = typed(ui::text(payload, "searchText"));
            match top(state) {
                Some(screen) if screen["query"].is_string() && screen["kind"] != "popular" => {
                    if screen["query"] == query.as_str() && screen["trouble"].is_null() {
                        return Ok(render(ctx, payload, state).await);
                    }
                    screen["query"] = query.into();
                }
                _ => return Ok(sdk::unchanged()),
            }
            // Each search is expensive: wait for the end of a word. A newer text cancels this.
            tokio::time::sleep(Duration::from_millis(300)).await;
            Load::First
        }
        "extension:load-more" => match top(state) {
            Some(screen) if screen["next"].is_string() => Load::More,
            _ => return Ok(sdk::unchanged()),
        },
        "extension:invoke-action" => return shared::told(invoke(ctx, payload, state).await),
        _ => return Ok(sdk::unchanged()),
    };
    reload(payload, state, how).await;
    Ok(render(ctx, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_read_from_iso_durations() {
        for (iso, expected) in [
            ("PT45S", "0:45"),
            ("PT3M5S", "3:05"),
            ("PT1H2M3S", "1:02:03"),
            ("P1DT1H", "25:00:00"),
            ("P0D", ""),
            ("", ""),
            ("nonsense", ""),
        ] {
            assert_eq!(length(iso), expected, "{iso}");
        }
        length("PT99999999999999999999999H");
    }

    #[test]
    fn google_errors_say_what_to_do() {
        let with = |reason: &str| explain(403, &json!({"error": {"errors": [{"reason": reason}]}}));
        let quota = with("quotaExceeded");
        assert!(quota.message.contains("midnight Pacific") && !quota.setup);
        assert_eq!(with("dailyLimitExceeded"), quota);
        assert_eq!(with("rateLimitExceeded").title, "Too many requests");
        assert!(with("accessNotConfigured").setup);
        let invalid = explain(400, &json!({"error": {"errors": [{"reason": "badRequest"}], "details": [{"reason": "API_KEY_INVALID"}]}}));
        assert_eq!((invalid.title.as_str(), invalid.setup), ("The API key does not work", true));
        assert!(explain(500, &Value::Null).message.contains("HTTP 500"));
        assert!(explain(401, &json!([1])).setup);
    }

    #[test]
    fn odd_items_are_skipped_or_read_with_gaps() {
        assert!(video(&json!({"id": {"videoId": "x"}})).is_none());
        let live = video(&json!({"id": "a", "snippet": {"title": "Группа\n\u{1F3B5}", "liveBroadcastContent": "live"},
            "liveStreamingDetails": {"concurrentViewers": "1200"}, "statistics": {"viewCount": "many"}}))
        .unwrap();
        assert_eq!((&live["type"], &live["watching"], &live["views"]), (&json!("live"), &json!(1200), &Value::Null));
        assert_eq!(live["title"], "Группа \u{1F3B5}");
        let hidden = channel(&json!({"id": "c", "statistics": {"hiddenSubscriberCount": true, "subscriberCount": "0"}})).unwrap();
        assert!(hidden["subscribers"].is_null());
    }

    #[test]
    fn suggestions_tell_addresses_from_searches() {
        let body = json!(["q", ["cat videos", "https://www.youtube.com/@cats", "javascript:alert(1)", 5, ""],
            ["", "Cats channel", "Bad", "", ""], [], {"google:suggesttype": ["QUERY", "NAVIGATION", "NAVIGATION"]}]);
        let rows = suggestions(&body);
        assert_eq!(rows.len(), 3);
        assert_eq!((&rows[0]["title"], &rows[0]["link"]), (&json!("cat videos"), &Value::Null));
        assert_eq!((&rows[1]["title"], &rows[1]["link"]), (&json!("Cats channel"), &json!("https://www.youtube.com/@cats")));
        assert_eq!(rows[2]["link"], Value::Null);
        assert!(suggestions(&json!({"unexpected": true})).is_empty());
    }

    #[test]
    fn search_addresses_are_encoded() {
        assert_eq!(results_url("рок & ролл"), "https://www.youtube.com/results?search_query=%D1%80%D0%BE%D0%BA%20%26%20%D1%80%D0%BE%D0%BB%D0%BB");
        assert_eq!(watch_url(&json!({"id": "a&b", "type": "video"})), "https://www.youtube.com/watch?v=a%26b");
    }
}
