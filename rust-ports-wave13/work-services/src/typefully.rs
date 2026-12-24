//! Typefully: write posts for several platforms at once, look through drafts, pick a social set.
mod media;

use crate::shared::{self, list, plain, ACTION, RUN};
use chrono::{DateTime, Duration, Local, NaiveTime, Timelike};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;

const API: &str = "https://api.typefully.com/v2/social-sets";
const KEYS: &str = "https://typefully.com/?settings=api";
/// Social sets: the default one, the last one used, and the platforms last chosen for each.
const STORE: &str = "social-sets";
const PAGE: usize = 50;
const PAGES: usize = 20;
const PLATFORMS: [(&str, &str); 5] = [
    ("x", "X"),
    ("linkedin", "LinkedIn"),
    ("threads", "Threads"),
    ("bluesky", "Bluesky"),
    ("mastodon", "Mastodon"),
];
const STATUSES: [(&str, &str); 6] = [
    ("all", "All"),
    ("draft", "Draft"),
    ("scheduled", "Scheduled"),
    ("published", "Published"),
    ("publishing", "Publishing"),
    ("error", "Error"),
];

// ---------------------------------------------------------------- service

struct Failure {
    text: String,
    /// The request may have reached Typefully although no answer came back.
    unsure: bool,
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.text
    }
}

struct Api {
    key: String,
}

impl Api {
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        let mut request = web::Request::new(method, format!("{API}{path}"))
            .bearer(&self.key)
            .header("Accept", "application/json");
        if let Some(body) = body {
            request.body = web::Body::Json(body);
        }
        let reply = request.send().await.map_err(|text| Failure { text, unsure: true })?;
        if reply.ok() {
            // A successful write with an unreadable answer is still a successful write.
            return Ok(if reply.body.is_empty() { Value::Null } else { reply.json().unwrap_or_default() });
        }
        let error = reply.json().unwrap_or_default()["error"].take();
        let details: Vec<&str> =
            list(&error["details"]).iter().map(|d| ui::text(d, "message")).filter(|m| !m.is_empty()).collect();
        let told = match (ui::text(&error, "message"), details.is_empty()) {
            ("", _) => details.join(", "),
            (message, true) => message.to_owned(),
            (message, false) => format!("{message}: {}", details.join(", ")),
        };
        let unsure = reply.status >= 500;
        let text = match reply.status {
            401 => "Typefully rejected the API key. Check it in the extension settings.".into(),
            400..=499 if reply.status != 429 && !told.is_empty() => shared::scrub(&told, &self.key),
            _ => reply.success().err().unwrap_or_default(),
        };
        Err(Failure { text, unsure })
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        Ok(self.send(Method::GET, path, None).await?)
    }

    async fn pages(&self, path: &str) -> Result<Vec<Value>, String> {
        let mut all = vec![];
        for _ in 0..PAGES {
            let page = self.get(&format!("{path}?limit={PAGE}&offset={}", all.len())).await?;
            let rows = page["results"].as_array().ok_or("Typefully sent an unexpected answer")?;
            all.extend(rows.iter().cloned());
            if rows.is_empty() || page["next"].is_null() {
                break;
            }
        }
        Ok(all)
    }
}

fn set_path(set: &str) -> String {
    format!("/{}", shared::segment(set))
}

fn draft_path(set: &str, draft: &str) -> String {
    format!("/{}/drafts/{}", shared::segment(set), shared::segment(draft))
}

// ---------------------------------------------------------------- social sets

fn set_name(set: &Value) -> String {
    let name = ui::clean_line(ui::text(set, "name"), 200);
    match ui::clean_line(ui::text(set, "username"), 100) {
        user if user.is_empty() => name,
        user => format!("{name} (@{user})"),
    }
}

/// The user's own sets first, then each team in the order it appears.
fn by_team(sets: &[Value]) -> Vec<(String, Vec<&Value>)> {
    let mut own = vec![];
    let mut teams: Vec<(String, String, Vec<&Value>)> = vec![];
    for set in sets {
        let team = plain(&set["team"]["id"]);
        if team.is_empty() {
            own.push(set);
            continue;
        }
        match teams.iter_mut().find(|(id, ..)| *id == team) {
            Some((.., members)) => members.push(set),
            None => teams.push((team, ui::clean_line(ui::text(&set["team"], "name"), 120), vec![set])),
        }
    }
    let mut groups = vec![];
    if !own.is_empty() {
        groups.push(("Personal".to_owned(), own));
    }
    groups.extend(teams.into_iter().map(|(_, name, members)| (name, members)));
    groups
}

/// The set to start with: the default, the last one used, or the first personal one.
fn preferred(sets: &[Value], wanted: &[&str]) -> String {
    let known = |id: &str| sets.iter().any(|s| plain(&s["id"]) == id);
    wanted
        .iter()
        .find(|id| !id.is_empty() && known(id))
        .map(|id| (*id).to_owned())
        .or_else(|| sets.iter().find(|s| s["team"].is_null()).or(sets.first()).map(|s| plain(&s["id"])))
        .unwrap_or_default()
}

async fn load_sets(api: &Api, state: &mut Value) -> Result<Vec<Value>, String> {
    if state["sets"].as_array().is_none() {
        state["sets"] = Value::Array(api.pages("").await?);
    }
    Ok(list(&state["sets"]).to_vec())
}

/// Remembering a choice is a convenience, so a failure is not reported.
async fn remember_choice(ctx: &ExtensionContext, set: &str, platforms: Option<Value>) {
    let set = set.to_owned();
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store["last"] = json!(set);
        if let Some(platforms) = platforms {
            store["platforms"][&set] = platforms;
        }
        Ok(())
    })
    .await;
}

async fn show_sets(ctx: &ExtensionContext, api: &Api, state: &mut Value) -> Result<Value, String> {
    let sets = load_sets(api, state).await?;
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut children = vec![];
    for (team, members) in by_team(&sets) {
        let rows: Vec<Value> = members
            .iter()
            .map(|set| {
                let id = plain(&set["id"]);
                let ids = vec![
                    view.action("Create Draft Here", "create", id.as_str()),
                    view.action("View Drafts Here", "browse", id.as_str()),
                    view.action("Set as Default", "default", json!({"id": id, "name": set_name(set)})),
                    refresh.clone(),
                ];
                let user = ui::clean_line(ui::text(set, "username"), 100);
                let handle = if user.is_empty() { String::new() } else { format!("@{user}") };
                let name = ui::clean_line(ui::text(set, "name"), 200);
                let mut item = ui::list_item(&format!("s-{id}"), &name, &handle, None, ids);
                if store["default"] == id.as_str() {
                    item["props"]["accessories"] = json!([{"tag": "Default"}]);
                }
                item["props"]["keywords"] = json!([user, team]);
                item
            })
            .collect();
        children.push(ui::section(&team, rows));
    }
    if children.is_empty() {
        children.push(ui::empty(
            "List.EmptyView",
            "No social sets",
            "Create one in Typefully first, then refresh.",
            &[refresh],
        ));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search social sets"}), children);
    Ok(shared::finish(view, state, "Social Sets", root))
}

// ---------------------------------------------------------------- drafts

fn one_line(value: &Value) -> String {
    ui::clean_line(value.as_str().unwrap_or_default(), 400)
}

fn draft_names(draft: &Value) -> (String, String) {
    match (one_line(&draft["draft_title"]), one_line(&draft["preview"])) {
        (title, preview) if !title.is_empty() => (title, preview),
        (_, preview) if !preview.is_empty() => (preview, String::new()),
        _ => ("Untitled Draft".into(), String::new()),
    }
}

/// The date that matters for a draft, and what it means.
fn draft_date(draft: &Value) -> Option<(&'static str, DateTime<Local>)> {
    [
        ("Scheduled", "scheduled_date"),
        ("Published", "published_at"),
        ("Updated", "updated_at"),
        ("Created", "created_at"),
    ]
    .into_iter()
    .find_map(|(label, key)| Some((label, shared::local(ui::text(draft, key))?)))
}

fn status_name(status: &str) -> String {
    STATUSES[1..]
        .iter()
        .find(|(key, _)| *key == status)
        .map_or_else(|| ui::clean_line(status, 40), |(_, name)| (*name).to_owned())
}

/// "in 3 hours", "2 days ago".
fn distance(at: DateTime<Local>, now: DateTime<Local>) -> String {
    let minutes = ((at - now).num_seconds() as f64 / 60.0).round() as i64;
    let (amount, unit) = match minutes.abs() {
        0 => return "now".into(),
        n @ 1..=59 => (n, "minute"),
        n @ 60..=1409 => ((n + 30) / 60, "hour"),
        n @ 1410..=43_199 => ((n + 720) / 1440, "day"),
        n @ 43_200..=524_159 => ((n + 21_600) / 43_200, "month"),
        n => ((n + 262_800) / 525_600, "year"),
    };
    let amount = amount.max(1);
    let plural = if amount == 1 { "" } else { "s" };
    if minutes > 0 {
        format!("in {amount} {unit}{plural}")
    } else {
        format!("{amount} {unit}{plural} ago")
    }
}

/// What the preview needs from the full draft. Drafts can be large; this is kept while the
/// command is open.
fn digest(full: &Value, pictures: &Map<String, Value>) -> Value {
    let posts = PLATFORMS
        .iter()
        .map(|(key, _)| list(&full["platforms"][*key]["posts"]))
        .find(|posts| !posts.is_empty())
        .unwrap_or_default();
    let mut markdown = vec![];
    let mut count = 0;
    let mut room = 12_000usize;
    for post in posts {
        let text = ui::text(post, "text");
        count += text.chars().count();
        let shown = ui::bounded(text, room);
        room = room.saturating_sub(shown.len());
        let mut part = ui::escape_markdown(&shown).replace('\n', "  \n");
        for id in list(&post["media_ids"]) {
            if let Some(picture) = pictures.get(&plain(id)).and_then(Value::as_str) {
                part.push_str(&format!("\n\n{picture}"));
            }
        }
        markdown.push(part);
    }
    let enabled: Vec<&str> =
        PLATFORMS.iter().filter(|(key, _)| full["platforms"][*key]["enabled"] == true).map(|(_, name)| *name).collect();
    let links: Vec<Value> = PLATFORMS
        .iter()
        .filter_map(|(key, name)| {
            let link = web::safe_link(ui::text(full, &format!("{key}_published_url")))?;
            Some(json!({"name": name, "url": link}))
        })
        .collect();
    json!({
        "markdown": markdown.join("\n\n---\n\n"),
        "characters": count,
        "platforms": enabled,
        "links": links,
        "notes": shared::shorten(ui::text(full, "scratchpad_text"), 600),
    })
}

/// A picture as markdown, or what kind of file it is.
fn picture(media: &Value) -> Option<Value> {
    if media["status"] != "ready" {
        return None;
    }
    let mime = ui::text(media, "mime");
    if mime.starts_with("video/") {
        return Some(json!("**Video attached**"));
    }
    if mime == "application/pdf" {
        return Some(json!("**PDF attached**"));
    }
    let urls = &media["media_urls"];
    let link = web::safe_link(ui::text(urls, "medium")).or_else(|| web::safe_link(ui::text(urls, "original")))?;
    let link = link.replace('(', "%28").replace(')', "%29");
    let name = ui::escape_markdown(&ui::clean_line(ui::text(media, "file_name"), 100));
    Some(json!(format!("![{name}]({link})")))
}

async fn details_of(api: &Api, set: &str, draft: &str) -> Result<Value, String> {
    let full = api.get(&draft_path(set, draft)).await?;
    let mut pictures = Map::new();
    let posts = PLATFORMS.iter().map(|(key, _)| list(&full["platforms"][*key]["posts"])).find(|p| !p.is_empty());
    for id in posts.unwrap_or_default().iter().flat_map(|p| list(&p["media_ids"])).map(plain).take(4) {
        // A picture that cannot be shown is left out of the preview.
        if let Ok(media) = api.get(&format!("{}/media/{}", set_path(set), shared::segment(&id))).await {
            if let Some(shown) = picture(&media) {
                pictures.insert(id, shown);
            }
        }
    }
    Ok(digest(&full, &pictures))
}

fn cache_key(draft: &Value) -> String {
    format!("{}@{}", plain(&draft["id"]), ui::text(draft, "updated_at"))
}

/// Loads the full drafts, a few at a time. After a failure the rest shows its short preview.
async fn load_details(api: &Arc<Api>, set: &str, drafts: &[Value], state: &mut Value) {
    let mut kept = Map::new();
    let mut waiting = vec![];
    for draft in drafts {
        let (key, id) = (cache_key(draft), plain(&draft["id"]));
        match state["details"].get(&key) {
            Some(known) => {
                kept.insert(key, known.clone());
            }
            None if !id.is_empty() => waiting.push((key, id)),
            None => {}
        }
    }
    waiting.reverse();
    let mut running = JoinSet::new();
    loop {
        while running.len() < 6 {
            let Some((key, id)) = waiting.pop() else { break };
            let (api, set) = (api.clone(), set.to_owned());
            running.spawn(async move { (key, details_of(&api, &set, &id).await) });
        }
        match running.join_next().await {
            Some(Ok((key, Ok(found)))) => {
                kept.insert(key, found);
            }
            Some(_) => waiting.clear(),
            None => break,
        }
    }
    state["details"] = Value::Object(kept);
}

fn link_row(title: &str, text: &str, target: &str) -> Value {
    ui::node("List.Item.Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![])
}

fn tags_row(title: &str, names: &[String]) -> Value {
    let tags = names
        .iter()
        .map(|name| ui::node("List.Item.Detail.Metadata.TagList.Item", json!({"text": name}), vec![]))
        .collect();
    ui::node("List.Item.Detail.Metadata.TagList", json!({"title": title}), tags)
}

fn draft_pane(draft: &Value, details: &Value, tags: &[String], share: Option<&str>) -> Value {
    let mut rows = vec![shared::label("Status", &status_name(ui::text(draft, "status")))];
    if let Some((label, at)) = draft_date(draft) {
        let text = format!("{} ({})", at.format("%a, %b %-d, %H:%M"), distance(at, Local::now()));
        rows.push(shared::label(label, &text));
    }
    let preview = ui::text(draft, "preview");
    let count = details["characters"].as_u64().unwrap_or(preview.chars().count() as u64);
    if count > 0 {
        rows.push(shared::label("Characters", &count.to_string()));
    }
    let platforms: Vec<String> = list(&details["platforms"]).iter().map(plain).collect();
    if !platforms.is_empty() {
        rows.push(tags_row("Platforms", &platforms));
    }
    for link in list(&details["links"]) {
        rows.push(link_row(ui::text(link, "name"), "View post", ui::text(link, "url")));
    }
    if let Some(share) = share {
        rows.push(link_row("Shared", "Public link", share));
    }
    if !tags.is_empty() {
        rows.push(tags_row("Tags", tags));
    }
    let notes = ui::text(details, "notes");
    if !notes.is_empty() {
        rows.push(shared::label("Notes", notes));
    }
    let markdown = match ui::text(details, "markdown") {
        "" if preview.trim().is_empty() => "_No text yet_".to_owned(),
        "" => ui::escape_markdown(&ui::bounded(preview, 12_000)),
        text => text.to_owned(),
    };
    shared::pane(&markdown, rows)
}

fn by_schedule(drafts: &mut [Value]) {
    // Drafts without a readable date come last.
    drafts.sort_by_key(|draft| {
        let at = shared::local(ui::text(draft, "scheduled_date"));
        (at.is_none(), at)
    });
}

struct Listing<'a> {
    title: &'a str,
    empty: &'a str,
    hint: &'a str,
    status: &'a str,
}

fn listing(status: &str) -> Listing<'static> {
    match status {
        "draft" => Listing { title: "Drafts", empty: "No drafts", hint: "Write your first one.", status: "draft" },
        "scheduled" => Listing {
            title: "Scheduled Drafts",
            empty: "Nothing is scheduled",
            hint: "Posts with a publishing time appear here.",
            status: "scheduled",
        },
        "published" => Listing {
            title: "Published Drafts",
            empty: "Nothing is published yet",
            hint: "Posts that went out appear here.",
            status: "published",
        },
        "publishing" => Listing { title: "Publishing", empty: "Nothing is going out now", hint: "", status: "publishing" },
        "error" => Listing { title: "Failed Drafts", empty: "No failed drafts", hint: "", status: "error" },
        _ => Listing { title: "Drafts", empty: "No drafts", hint: "Write your first one.", status: "" },
    }
}

/// `reload` is false when only the look of the list changed.
async fn show_drafts(
    ctx: &ExtensionContext,
    api: &Arc<Api>,
    command: &str,
    state: &mut Value,
    reload: bool,
) -> Result<Value, String> {
    let fixed = match command {
        "drafts" => "draft",
        "view-scheduled" => "scheduled",
        "view-posted" => "published",
        _ => "",
    };
    let nested = fixed.is_empty();
    let sets = load_sets(api, state).await?;
    if ui::text(state, "set").is_empty() || !sets.iter().any(|s| plain(&s["id"]) == ui::text(state, "set")) {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        state["set"] = json!(preferred(&sets, &[ui::text(&store, "default"), ui::text(&store, "last")]));
    }
    let set = ui::text(state, "set").to_owned();
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if set.is_empty() {
        let empty = ui::empty(
            "List.EmptyView",
            "No social sets",
            "Create one in Typefully first, then refresh.",
            &[refresh],
        );
        let root = ui::node("List", json!({"searchBarPlaceholder": "Search drafts"}), vec![empty]);
        return Ok(shared::finish(view, state, "Drafts", root));
    }
    let filter = if nested { ui::text(state, "status").to_owned() } else { fixed.to_owned() };
    let listing = listing(&filter);
    if reload || state["drafts"].as_array().is_none() {
        let query = if listing.status.is_empty() { String::new() } else { format!("status={}&", listing.status) };
        let path = format!("{}/drafts?{query}limit={PAGE}", set_path(&set));
        let tag_path = format!("{}/tags", set_path(&set));
        let (page, tags) = tokio::join!(api.get(&path), api.pages(&tag_path));
        let mut drafts = page?["results"].as_array().cloned().ok_or("Typefully sent an unexpected answer")?;
        if listing.status == "scheduled" {
            by_schedule(&mut drafts);
        }
        // Without the tag names their short forms are shown.
        state["tags"] = Value::Array(tags.unwrap_or_default());
        state["drafts"] = Value::Array(drafts);
        remember_choice(ctx, &set, None).await;
    }
    let drafts = list(&state["drafts"]).to_vec();
    let detail = state["hide"] != true && !drafts.is_empty();
    if detail {
        load_details(api, &set, &drafts, state).await;
    }

    let tags = list(&state["tags"]).to_vec();
    let create = view.action("Create Draft", "create", set.as_str());
    let toggle = view.action(if detail { "Hide Preview" } else { "Show Preview" }, "preview", Value::Null);
    shared::shortcut(&mut view, &toggle, "d", &["cmd", "shift"]);
    let rows: Vec<Value> = drafts
        .iter()
        .enumerate()
        .map(|(index, draft)| {
            let id = plain(&draft["id"]);
            let (title, subtitle) = draft_names(draft);
            let private = ui::text(draft, "private_url");
            let share = web::safe_link(ui::text(draft, "share_url"));
            let mut ids = vec![view.action("Open Draft", "open", private)];
            if let Some(share) = &share {
                ids.push(view.action("Open Share URL", "open", share.as_str()));
            }
            ids.push(view.action("Copy Draft URL", "copy", private));
            match &share {
                Some(share) => ids.push(view.action("Copy Public URL", "copy", share.as_str())),
                None => ids.push(view.action("Share Draft & Copy URL", "share", id.as_str())),
            }
            ids.extend([toggle.clone(), create.clone()]);
            let name = shared::shorten(&title, 80);
            let delete = view.action("Delete Draft", "delete", json!({"id": id, "name": name}));
            shared::destructive(&mut view, &delete);
            ids.extend([delete, refresh.clone()]);

            let status = ui::text(draft, "status");
            let names: Vec<String> = list(&draft["tags"])
                .iter()
                .map(|slug| {
                    let known = tags.iter().find(|t| t["slug"] == *slug).map(|t| one_line(&t["name"]));
                    known.filter(|n| !n.is_empty()).unwrap_or_else(|| ui::clean_line(&plain(slug), 100))
                })
                .collect();
            let mut accessories = vec![];
            if listing.status.is_empty() && !detail {
                accessories.push(json!({"tag": status_name(status)}));
            }
            if let Some((_, at)) = draft_date(draft) {
                let text = if detail {
                    distance(at, Local::now())
                } else {
                    at.format("%b %-d, %H:%M").to_string()
                };
                accessories.push(json!({"text": text}));
            }
            let mut item = ui::list_item(&format!("d-{index}-{id}"), &title, &subtitle, None, ids);
            item["props"]["accessories"] = json!(accessories);
            let mut keywords = names.clone();
            keywords.push(status_name(status));
            item["props"]["keywords"] = json!(keywords);
            if detail {
                let known = &state["details"][cache_key(draft)];
                item["children"] = json!([draft_pane(draft, known, &names, share.as_deref())]);
            }
            item
        })
        .collect();
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", listing.empty, listing.hint, &[create, refresh])]
    } else {
        vec![ui::section(&format!("{}: {}", listing.title, rows.len()), rows)]
    };
    let accessory = if nested {
        let chosen = if listing.status.is_empty() { "all" } else { listing.status };
        view.dropdown("Status", chosen, "status", STATUSES.into_iter())
    } else {
        let mut field = view.dropdown("Social set", &set, "set", std::iter::empty());
        let sections = by_team(&sets).into_iter().map(|(team, members)| {
            let options = members
                .iter()
                .map(|s| {
                    let props = json!({"value": plain(&s["id"]), "title": set_name(s)});
                    ui::node("List.Dropdown.Item", props, vec![])
                })
                .collect();
            ui::node("List.Dropdown.Section", json!({"title": team}), options)
        });
        field["children"] = Value::Array(sections.collect());
        field
    };
    let mut props = json!({"searchBarPlaceholder": "Search drafts", "isShowingDetail": detail,
                           "searchBarAccessory": accessory});
    let mut title = listing.title.to_owned();
    if nested {
        props["backActionId"] = json!(view.callback("back", Value::Null));
        if let Some(set) = sets.iter().find(|s| plain(&s["id"]) == set) {
            title = format!("{}: {title}", ui::clean_line(ui::text(set, "name"), 80));
        }
    }
    let root = ui::node("List", props, children);
    Ok(shared::finish(view, state, &title, root))
}

async fn share(ctx: &ExtensionContext, api: &Api, set: &str, draft: &str) -> Result<(), String> {
    if draft.is_empty() {
        return Err("This draft has no public link yet".into());
    }
    let updated = api.send(Method::PATCH, &draft_path(set, draft), Some(json!({"share": true}))).await?;
    let link = web::safe_link(ui::text(&updated, "share_url")).ok_or("Typefully returned no public link")?;
    ui::copy_text(ctx, &link, "").await.map(|_| ())
}

/// `Ok(false)` when the user declined.
async fn delete(ctx: &ExtensionContext, api: &Api, set: &str, data: &Value) -> Result<bool, String> {
    let id = ui::text(data, "id");
    if id.is_empty() {
        return Err("This draft cannot be deleted here. Open it in Typefully.".into());
    }
    let message = format!("\"{}\" is removed from Typefully. This cannot be undone.", ui::text(data, "name"));
    if !shared::confirm(ctx, "Delete this draft?", &message, "Delete", true).await? {
        return Ok(false);
    }
    api.send(Method::DELETE, &draft_path(set, id), None).await?;
    Ok(true)
}

// ---------------------------------------------------------------- posts

/// Lines of only `---` separate the posts of a thread.
fn split(content: &str) -> Vec<String> {
    let mut posts = vec![String::new()];
    for line in content.lines() {
        if line.trim_end() == "---" {
            posts.push(String::new());
        } else if let Some(post) = posts.last_mut() {
            post.push_str(line);
            post.push('\n');
        }
    }
    posts.iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect()
}

/// LinkedIn has no threads: there the parts become one post.
fn posts(content: &str, platform: &str, media: &[String]) -> Vec<Value> {
    let mut parts = split(content);
    if platform == "linkedin" && parts.len() > 1 {
        parts = vec![parts.join("\n\n")];
    }
    if parts.is_empty() && !media.is_empty() {
        parts.push(String::new());
    }
    let mut posts: Vec<Value> = parts.into_iter().map(|text| json!({"text": text})).collect();
    if let Some(first) = posts.first_mut().filter(|_| !media.is_empty()) {
        first["media_ids"] = json!(media);
    }
    posts
}

fn strings(value: &Value) -> Vec<String> {
    list(value).iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

/// The full address of what `publish_at` accepts, and how to describe it to the user.
fn publish_at(form: &Value, now: DateTime<Local>) -> Result<Option<(String, String)>, String> {
    match ui::text(form, "publishOption") {
        "now" => Ok(Some(("now".into(), "right away".into()))),
        "next-free-slot" => Ok(Some(("next-free-slot".into(), "in the next free slot of your queue".into()))),
        "schedule" => {
            let day = shared::typed_day(ui::text(form, "scheduleDate")).ok_or("Enter the publish date as YYYY-MM-DD")?;
            let time = NaiveTime::parse_from_str(ui::text(form, "scheduleTime"), "%H:%M")
                .map_err(|_| "Choose a publish time")?;
            let at = shared::on_wall(day.and_time(time)).ok_or("Choose another publish time")?;
            if at <= now {
                return Err("That publish time has passed. Choose a later one.".into());
            }
            Ok(Some((shared::iso(at), format!("on {}", at.format("%A, %B %-d, at %H:%M")))))
        }
        _ => Ok(None),
    }
}

/// The next quarter of an hour that is at least an hour away.
fn suggested(now: DateTime<Local>) -> (String, String) {
    let at = now + Duration::hours(1);
    let at = at + Duration::minutes(i64::from((15 - at.minute() % 15) % 15));
    (at.format("%Y-%m-%d").to_string(), at.format("%H:%M").to_string())
}

fn new_form(now: DateTime<Local>) -> Value {
    let (day, time) = suggested(now);
    json!({"content": "", "images": [], "publishOption": "draft", "scheduleDate": day, "scheduleTime": time,
           "shareOption": "no", "draftTitle": "", "scratchpadText": ""})
}

fn picker(id: &str, title: &str, hint: &str, chosen: &[String], options: &[(String, String)]) -> Value {
    let options = options
        .iter()
        .map(|(value, title)| ui::node("Form.TagPicker.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    let props = json!({"id": id, "title": title, "placeholder": hint, "defaultValue": chosen});
    ui::node("Form.TagPicker", props, options)
}

/// Platforms and tags belong to a social set, so each set has its own fields.
fn field_id(kind: &str, set: &str) -> String {
    format!("{kind}-{set}")
}

async fn show_form(ctx: &ExtensionContext, api: &Api, state: &mut Value) -> Result<Value, String> {
    let sets = load_sets(api, state).await?;
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let wanted = [
        ui::text(&state["form"], "socialSetId"),
        ui::text(&store, "default"),
        ui::text(&store, "last"),
    ];
    let set = preferred(&sets, &wanted);
    if set.is_empty() {
        return Err("You have no social set yet. Create one in Typefully first.".into());
    }
    state["form"]["socialSetId"] = json!(set);
    if state["about"][&set].is_null() {
        let path = set_path(&set);
        let (about, tag_path) = (format!("{path}/"), format!("{path}/tags"));
        let (about, tags) = tokio::join!(api.get(&about), api.pages(&tag_path));
        let about = about?;
        // Tags are optional: without them the form still works.
        state["about"][&set] = json!({"platforms": about["platforms"], "tags": tags.unwrap_or_default()});
    }
    let about = state["about"][&set].clone();
    let usable: Vec<(String, String)> = PLATFORMS
        .iter()
        .filter(|(key, _)| !about["platforms"].is_object() || !about["platforms"][*key].is_null())
        .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
        .collect();
    let form = state["form"].clone();
    let text = |key: &str| ui::text(&form, key);
    let known = |chosen: Vec<String>, options: &[(String, String)]| -> Vec<String> {
        chosen.into_iter().filter(|c| options.iter().any(|(value, _)| value == c)).collect()
    };
    let platform_id = field_id("platforms", &set);
    let mut platforms = if form[&platform_id].is_array() {
        known(strings(&form[&platform_id]), &usable)
    } else {
        known(strings(&store["platforms"][&set]), &usable)
    };
    if platforms.is_empty() && !form[&platform_id].is_array() {
        platforms.extend(usable.first().map(|(key, _)| key.clone()));
    }
    let tags: Vec<(String, String)> =
        list(&about["tags"]).iter().map(|t| (plain(&t["slug"]), one_line(&t["name"]))).collect();
    let tag_id = field_id("tags", &set);

    let mut view = ui::View::default();
    let pick_set = view.callback("form-set", Value::Null);
    let pick_time = view.callback("form-publish", Value::Null);
    // The app sends the typed values only with a submit action, and all of these need them.
    let mut ids = vec![view.submit("Create Draft", "save", Value::Null)];
    for (title, verb) in [
        ("Attach Image from Clipboard", "attach"),
        ("Paste from Clipboard", "paste"),
        ("Clear Content", "clear"),
        ("Remove Images", "detach"),
    ] {
        ids.push(view.submit(title, verb, Value::Null));
    }
    shared::shortcut(&mut view, &ids[1], "v", &["cmd", "shift"]);

    let mut set_field = shared::choice("socialSetId", "Social Set", &set, Some(&pick_set), []);
    let groups = by_team(&sets).into_iter().map(|(team, members)| {
        let options = members.iter().map(|s| shared::option(&plain(&s["id"]), &set_name(s))).collect();
        ui::node("Form.Dropdown.Section", json!({"title": team}), options)
    });
    set_field["children"] = Value::Array(groups.collect());

    let mut content = shared::input(
        "Form.TextArea",
        "content",
        "Content",
        text("content"),
        "Write your post. A line with --- starts the next post of a thread.",
    );
    // Text that came from an action replaces what is in the field, unless the user typed on.
    let replacement = state["replace"].take();
    if let Some(base) = replacement["base"].as_str() {
        content["props"]["value"] = json!(text("content"));
        content["props"]["replacementId"] = replacement["id"].clone();
        content["props"]["replacementBase"] = json!(base);
    }
    let mut images = ui::node(
        "Form.FilePicker",
        json!({"id": "images", "title": "Images", "allowMultipleSelection": true, "canChooseDirectories": false,
               "info": "Up to 4 PNG, JPEG, WebP or GIF files. They go with the first post on every platform.",
               "defaultValue": form["images"]}),
        vec![],
    );
    if replacement["images"] == true {
        images["props"]["value"] = form["images"].clone();
    }
    let mut fields = vec![
        set_field,
        picker(&platform_id, "Platforms", "Where to post", &platforms, &usable),
        content,
        ui::node(
            "Form.Description",
            json!({"title": "", "text": "LinkedIn has no threads: there the parts become one post."}),
            vec![],
        ),
        images,
        ui::node("Form.Separator", json!({}), vec![]),
        shared::choice(
            "publishOption",
            "Publish",
            text("publishOption"),
            Some(&pick_time),
            [
                ("draft", "Save as draft"),
                ("now", "Publish now"),
                ("next-free-slot", "Next free slot"),
                ("schedule", "Schedule"),
            ]
            .map(|(value, title)| (value.to_owned(), title.to_owned())),
        ),
    ];
    if text("publishOption") == "schedule" {
        fields.push(shared::input("Form.DatePicker", "scheduleDate", "Publish Date", text("scheduleDate"), "YYYY-MM-DD"));
        let times = (0..96).map(|n| {
            let time = format!("{:02}:{:02}", n / 4, n % 4 * 15);
            (time.clone(), time)
        });
        fields.push(shared::choice("scheduleTime", "Publish Time", text("scheduleTime"), None, times));
        let note = "In your computer's time zone.";
        fields.push(ui::node("Form.Description", json!({"title": "", "text": note}), vec![]));
    }
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    let answers = [("no", "No"), ("yes", "Yes")].map(|(value, title)| (value.to_owned(), title.to_owned()));
    fields.push(shared::choice("shareOption", "Create Public Link", text("shareOption"), None, answers));
    fields.push(shared::input("Form.TextField", "draftTitle", "Draft Title", text("draftTitle"), "Optional"));
    fields.push(shared::input("Form.TextArea", "scratchpadText", "Notes", text("scratchpadText"), "Only for you"));
    if !tags.is_empty() {
        fields.push(picker(&tag_id, "Tags", "Optional", &known(strings(&form[&tag_id]), &tags), &tags));
    }
    let mut props = json!({"actionIds": ids});
    if state["home"] != "form" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("Form", props, fields);
    Ok(shared::finish(view, state, "New Draft", root))
}

struct Ready {
    set: String,
    platforms: Vec<String>,
    images: Vec<String>,
    when: Option<(String, String)>,
}

fn prepare(form: &Value, now: DateTime<Local>) -> Result<Ready, String> {
    let set = ui::text(form, "socialSetId").to_owned();
    let platforms = strings(&form[field_id("platforms", &set)]);
    let images = strings(&form["images"]);
    if split(ui::text(form, "content")).is_empty() && images.is_empty() {
        return Err("Write something or attach an image first".into());
    }
    if platforms.is_empty() {
        return Err("Choose at least one platform".into());
    }
    if images.len() > media::MOST {
        return Err(format!("Attach at most {} images", media::MOST));
    }
    Ok(Ready { set, platforms, images, when: publish_at(form, now)? })
}

/// `Ok(None)` when the user declined.
async fn create(ctx: &ExtensionContext, api: &Api, state: &Value) -> Result<Option<Value>, String> {
    let form = &state["form"];
    let ready = prepare(form, Local::now())?;
    media::check(&ready.images).await?;
    if let Some((at, when)) = &ready.when {
        let names: Vec<&str> =
            PLATFORMS.iter().filter(|(key, _)| ready.platforms.iter().any(|p| p == key)).map(|(_, n)| *n).collect();
        let owner = list(&state["sets"]).iter().find(|s| plain(&s["id"]) == ready.set).map(set_name).unwrap_or_default();
        let (title, action) =
            if at == "now" { ("Publish this now?", "Publish") } else { ("Schedule this post?", "Schedule") };
        let message = format!("Typefully posts it to {} for {owner} {when}.", names.join(", "));
        if !shared::confirm(ctx, title, &message, action, false).await? {
            return Ok(None);
        }
    }
    let mut uploaded = vec![];
    for (index, image) in ready.images.iter().enumerate() {
        let id = media::upload(api, &ready.set, image)
            .await
            .map_err(|error| format!("Image {} was not uploaded. {error} Nothing was posted.", index + 1))?;
        uploaded.push(id);
    }
    let content = ui::text(form, "content");
    let platforms: Map<String, Value> = ready
        .platforms
        .iter()
        .map(|key| (key.clone(), json!({"enabled": true, "posts": posts(content, key, &uploaded)})))
        .collect();
    let mut body = json!({"platforms": platforms});
    for (key, field) in [("draft_title", "draftTitle"), ("scratchpad_text", "scratchpadText")] {
        let value = ui::text(form, field).trim();
        if !value.is_empty() {
            body[key] = json!(value);
        }
    }
    let tags = strings(&form[field_id("tags", &ready.set)]);
    if !tags.is_empty() {
        body["tags"] = json!(tags);
    }
    if form["shareOption"] == "yes" {
        body["share"] = json!(true);
    }
    if let Some((at, _)) = &ready.when {
        body["publish_at"] = json!(at);
    }
    let path = format!("{}/drafts", set_path(&ready.set));
    let draft = api.send(Method::POST, &path, Some(body)).await.map_err(|failure| {
        if failure.unsure {
            format!("{} The post may still have been saved: look in Typefully before you try again.", failure.text)
        } else {
            failure.text
        }
    })?;
    remember_choice(ctx, &ready.set, Some(json!(ready.platforms))).await;
    media::discard(ctx, &ready.images).await;
    Ok(Some(json!({
        "draft": draft,
        "outcome": match &ready.when {
            None => "Draft created".to_owned(),
            Some((at, _)) if at == "now" => "Post is being published".into(),
            Some((_, when)) => format!("Post scheduled {when}"),
        },
    })))
}

fn show_created(made: &Value, state: &mut Value) -> Value {
    let set = state["form"]["socialSetId"].clone();
    state["form"] = new_form(Local::now());
    state["form"]["socialSetId"] = set;
    state["screen"] = json!("created");
    let mut view = ui::View::default();
    let mut ids = vec![];
    let draft = &made["draft"];
    if let Some(link) = web::safe_link(ui::text(draft, "private_url")) {
        ids.push(view.action("Open Draft", "open", link.as_str()));
        ids.push(view.action("Copy Draft URL", "copy", link));
    }
    if let Some(link) = web::safe_link(ui::text(draft, "share_url")) {
        ids.push(view.action("Copy Public URL", "copy", link));
    }
    ids.push(view.action("Create Another Draft", "another", Value::Null));
    let outcome = ui::text(made, "outcome");
    let (name, _) = draft_names(draft);
    let markdown = format!("# {outcome}\n\n{}", ui::escape_markdown(&shared::shorten(&name, 300)));
    let mut props = json!({"markdown": markdown, "actionIds": ids});
    if state["home"] != "form" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("Detail", props, vec![]);
    let reply = shared::finish(view, state, "New Draft", root);
    shared::with_toast(reply, true, outcome, "")
}

// ---------------------------------------------------------------- commands

async fn show(
    ctx: &ExtensionContext,
    api: &Arc<Api>,
    command: &str,
    state: &mut Value,
    reload: bool,
) -> Value {
    let result = match ui::text(state, "screen") {
        "form" => show_form(ctx, api, state).await,
        "sets" => show_sets(ctx, api, state).await,
        _ => show_drafts(ctx, api, command, state, reload).await,
    };
    result.unwrap_or_else(|error| shared::problem(state, "Could not load Typefully", &error))
}

/// Takes over what was typed. The next view shows it again.
fn remember(state: &mut Value, payload: &Value) {
    if let Some(values) = payload["formValues"].as_object() {
        for (key, value) in values {
            state["form"][key] = value.clone();
        }
    }
}

/// Text or images that an action of the form puts into its fields.
async fn fill(ctx: &ExtensionContext, verb: &str, state: &mut Value) -> Result<(), String> {
    let typed = ui::text(&state["form"], "content").to_owned();
    let mut images = strings(&state["form"]["images"]);
    match verb {
        "paste" => {
            let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
            let text = reply.as_str().unwrap_or_else(|| ui::text(&reply, "text"));
            if text.trim().is_empty() {
                return Err("The clipboard has no text".into());
            }
            let gap = if typed.is_empty() { "" } else { "\n" };
            state["form"]["content"] = json!(ui::bounded(&format!("{typed}{gap}{text}"), 400_000));
        }
        "clear" => state["form"]["content"] = json!(""),
        "attach" => {
            if images.len() >= media::MOST {
                return Err(format!("There are already {} images", media::MOST));
            }
            images.push(media::from_clipboard(ctx).await?);
            state["form"]["images"] = json!(images);
        }
        _ => {
            media::discard(ctx, &images).await;
            state["form"]["images"] = json!([]);
        }
    }
    let count = state["fills"].as_u64().unwrap_or(0) + 1;
    state["fills"] = json!(count);
    state["replace"] = if matches!(verb, "paste" | "clear") {
        json!({"id": format!("fill-{count}"), "base": typed})
    } else {
        json!({"images": true})
    };
    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if !matches!(op, RUN | ACTION) {
        return Ok(sdk::unchanged());
    }
    let action = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &action {
        if let Some(done) = shared::common(ctx, verb, data).await {
            return done;
        }
    }
    let key = shared::pref(payload, "apiKey");
    if key.is_empty() {
        state["screen"] = Value::Null;
        let text = "Add your Typefully API key in the settings. Create one in Typefully under Settings, API.";
        return Ok(shared::setup(state, "Typefully", text, Some(KEYS)));
    }
    let api = Arc::new(Api { key });
    if state["screen"].is_null() {
        let home = match command {
            "create-draft" => "form",
            "social-sets" => "sets",
            _ => "drafts",
        };
        state["home"] = json!(home);
        state["screen"] = json!(home);
        if home == "form" {
            state["form"] = new_form(Local::now());
            media::tidy(ctx).await;
        }
    }
    let Some((verb, data)) = action else {
        return Ok(show(ctx, &api, command, state, true).await);
    };
    let chosen = &payload["formValues"]["value"];
    let set = ui::text(state, "set").to_owned();
    let mut outcome: Option<(Result<&str, String>, &str)> = None;
    let mut reload = true;
    match verb.as_str() {
        "refresh" => {
            state["sets"] = Value::Null;
            state["about"] = Value::Null;
        }
        "preview" => {
            state["hide"] = json!(state["hide"] != true);
            reload = false;
        }
        "set" => state["set"] = chosen.clone(),
        "status" => state["status"] = chosen.clone(),
        "browse" => {
            state["set"] = data;
            state["status"] = json!("all");
            state["screen"] = json!("drafts");
        }
        "create" => {
            state["back"] = state["screen"].clone();
            state["form"] = new_form(Local::now());
            state["form"]["socialSetId"] = data;
            state["screen"] = json!("form");
        }
        "back" => {
            let leaving = matches!(ui::text(state, "screen"), "form" | "created");
            let own: Vec<String> = strings(&state["form"]["images"]);
            media::discard(ctx, &own).await;
            state["screen"] = if leaving { state["back"].clone() } else { state["home"].clone() };
            state["form"] = Value::Null;
        }
        "another" => state["screen"] = json!("form"),
        "default" => {
            let id = data["id"].clone();
            let saved = sdk::update_store(ctx, STORE, move |store| {
                store["default"] = id;
                Ok(())
            });
            let saved = saved.await.map(|_| "Default social set changed");
            outcome = Some((saved, "Default not changed"));
        }
        "share" => {
            let done = share(ctx, &api, &set, data.as_str().unwrap_or_default()).await;
            outcome = Some((done.map(|()| "Public link copied"), "Draft not shared"));
        }
        "delete" => match delete(ctx, &api, &set, &data).await {
            Ok(false) => return Ok(sdk::unchanged()),
            Ok(true) => outcome = Some((Ok("Draft deleted"), "")),
            Err(error) => outcome = Some((Err(error), "Draft not deleted")),
        },
        "form-set" => state["form"]["socialSetId"] = chosen.clone(),
        "form-publish" => state["form"]["publishOption"] = chosen.clone(),
        "attach" | "paste" | "clear" | "detach" => {
            remember(state, payload);
            if let Err(error) = fill(ctx, &verb, state).await {
                return Ok(ui::toast("Nothing was added", &error, false));
            }
        }
        "save" => {
            remember(state, payload);
            let snapshot = state.clone();
            match create(ctx, &api, &snapshot).await {
                Ok(Some(made)) => return Ok(show_created(&made, state)),
                Ok(None) => return Ok(sdk::unchanged()),
                Err(error) => outcome = Some((Err(error), "Draft not created")),
            }
        }
        _ => {}
    }
    let reply = show(ctx, &api, command, state, reload).await;
    Ok(match outcome {
        None => reply,
        Some((Ok(done), _)) => shared::with_toast(reply, true, done, ""),
        Some((Err(error), title)) => shared::with_toast(reply, false, title, &error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_split_on_their_own_line() {
        assert_eq!(split("one\r\n---\r\ntwo\n\n---\n\n\n---\nthree"), ["one", "two", "three"]);
        assert_eq!(split("a --- b\n----\n-- -"), ["a --- b\n----\n-- -"]);
        assert_eq!(split("---\nПервый 🎉\n---"), ["Первый 🎉"]);
        for empty in ["", "  \n ", "---", "---\n---"] {
            assert!(split(empty).is_empty(), "{empty:?}");
        }
        assert_eq!(split(&"д".repeat(100_000))[0].chars().count(), 100_000);
    }

    #[test]
    fn linkedin_gets_one_post_and_images_go_first() {
        let media = ["m1".to_owned(), "m2".to_owned()];
        assert_eq!(
            json!(posts("one\n---\ntwo", "x", &media)),
            json!([{"text": "one", "media_ids": ["m1", "m2"]}, {"text": "two"}])
        );
        assert_eq!(json!(posts("one\n---\ntwo", "linkedin", &[])), json!([{"text": "one\n\ntwo"}]));
        assert_eq!(json!(posts(" ", "x", &media[..1])), json!([{"text": "", "media_ids": ["m1"]}]));
        assert!(posts("", "x", &[]).is_empty());
    }

    fn at(text: &str) -> DateTime<Local> {
        shared::typed_moment(text).unwrap()
    }

    #[test]
    fn schedules_use_local_time_and_must_be_ahead() {
        let mut form = json!({"publishOption": "schedule", "scheduleDate": "2026-03-05", "scheduleTime": "14:15"});
        let (sent, told) = publish_at(&form, at("2026-03-05 14:00")).unwrap().unwrap();
        assert_eq!(shared::local(&sent), Some(at("2026-03-05 14:15")));
        assert_eq!(told, "on Thursday, March 5, at 14:15");
        assert!(publish_at(&form, at("2026-03-05 14:15")).unwrap_err().contains("passed"));
        form["scheduleDate"] = json!("завтра");
        assert!(publish_at(&form, at("2026-03-05 14:00")).is_err());
        form["publishOption"] = json!("draft");
        assert_eq!(publish_at(&form, at("2026-03-05 14:00")), Ok(None));
        form["publishOption"] = json!("now");
        assert_eq!(publish_at(&form, at("2026-03-05 14:00")).unwrap().unwrap().0, "now");
    }

    #[test]
    fn the_suggested_time_is_a_choice_of_the_list() {
        assert_eq!(suggested(at("2026-03-05 14:00")), ("2026-03-05".into(), "15:00".into()));
        assert_eq!(suggested(at("2026-03-05 22:50")), ("2026-03-06".into(), "00:00".into()));
    }

    #[test]
    fn incomplete_forms_are_explained() {
        let now = at("2026-03-05 14:00");
        let good = json!({"socialSetId": "7", "platforms-7": ["x"], "content": "Привет", "images": []});
        assert!(prepare(&good, now).is_ok());
        for (key, value, part) in [
            ("content", json!("---"), "Write"),
            ("platforms-7", json!([]), "platform"),
            ("images", json!(["1", "2", "3", "4", "5"]), "at most"),
        ] {
            let mut form = good.clone();
            form[key] = value;
            let error = prepare(&form, now).err().unwrap();
            assert!(error.contains(part), "{key}: {error}");
        }
        let mut other = good.clone();
        other["socialSetId"] = json!("8");
        assert!(prepare(&other, now).is_err(), "platforms of another set do not count");
    }

    #[test]
    fn the_first_set_is_the_default_then_the_last_used() {
        let sets = [json!({"id": 1, "team": {"id": "t", "name": "Team"}}), json!({"id": 2}), json!({"id": 3, "team": null})];
        assert_eq!(preferred(&sets, &["3", "1"]), "3");
        assert_eq!(preferred(&sets, &["9", "1"]), "1");
        assert_eq!(preferred(&sets, &["", ""]), "2");
        assert_eq!(preferred(&sets[..1], &[]), "1");
        assert_eq!(preferred(&[], &["1"]), "");
        let groups = by_team(&sets);
        assert_eq!(groups.iter().map(|(n, s)| (n.as_str(), s.len())).collect::<Vec<_>>(), [("Personal", 2), ("Team", 1)]);
    }

    #[test]
    fn drafts_have_a_name_a_date_and_an_order() {
        assert_eq!(draft_names(&json!({"draft_title": " A\nb ", "preview": "p"})), ("A b".into(), "p".into()));
        assert_eq!(draft_names(&json!({"draft_title": null, "preview": "Привет 🎉"})), ("Привет 🎉".into(), String::new()));
        assert_eq!(draft_names(&json!({})).0, "Untitled Draft");
        assert_eq!(draft_date(&json!({"scheduled_date": "bad", "created_at": "2026-03-05T10:00:00Z"})).unwrap().0, "Created");
        let mut drafts = vec![
            json!({"id": 1}),
            json!({"id": 2, "scheduled_date": "2026-03-06T10:00:00Z"}),
            json!({"id": 3, "scheduled_date": "2026-03-05T23:00:00-08:00"}),
        ];
        by_schedule(&mut drafts);
        assert_eq!(drafts.iter().map(|d| plain(&d["id"])).collect::<Vec<_>>(), ["3", "2", "1"]);
    }

    #[test]
    fn distances_read_well() {
        let now = at("2026-03-05 12:00");
        for (text, expected) in [
            ("2026-03-05 12:00", "now"),
            ("2026-03-05 12:01", "in 1 minute"),
            ("2026-03-05 09:00", "3 hours ago"),
            ("2026-03-05 11:00", "1 hour ago"),
            ("2026-03-07 12:00", "in 2 days"),
            ("2026-01-04 12:00", "2 months ago"),
            ("2028-03-05 12:00", "in 2 years"),
        ] {
            assert_eq!(distance(at(text), now), expected);
        }
    }

    #[test]
    fn the_preview_escapes_posts_and_keeps_only_real_links() {
        let full = json!({
            "platforms": {"x": null, "linkedin": {"enabled": true, "posts": [
                {"text": "a [link](javascript:x)", "media_ids": ["m"]}, {"text": "🎉"}]}},
            "x_published_url": "javascript:alert(1)",
            "linkedin_published_url": "https://linkedin.com/p/1",
        });
        let media = json!({"status": "ready", "mime": "image/png", "file_name": "a].png",
                           "media_urls": {"medium": "https://cdn.example/a(1).png"}});
        let pictures = Map::from_iter([("m".to_owned(), picture(&media).unwrap())]);
        let shown = digest(&full, &pictures);
        assert!(ui::text(&shown, "markdown").contains("\\[link\\]"));
        assert!(ui::text(&shown, "markdown").contains("(https://cdn.example/a%281%29.png)"));
        assert_eq!(shown["platforms"], json!(["LinkedIn"]));
        assert_eq!(shown["links"], json!([{"name": "LinkedIn", "url": "https://linkedin.com/p/1"}]));
        assert_eq!(shown["characters"], 23);
        assert_eq!(digest(&Value::Null, &Map::new())["characters"], 0);
        assert_eq!(picture(&json!({"status": "processing"})), None);
    }
}
