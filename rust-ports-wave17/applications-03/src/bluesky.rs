//! Bluesky: timeline, posts, people and notifications over the AT Protocol.
mod api;
mod posts;

use crate::{kit::{self, array, icon, note, tag, text, After, App, Fault, Page, Row, View}, tray::{self, Menu, Source}};
use api::Api;
use posts::{account, address, name, Mark};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const VIEWS: &str = "views";

struct Bluesky<'a> {
    command: &'a str,
    preferences: &'a Value,
}

fn screen(kind: &str) -> Value {
    json!({"kind": kind})
}

fn feed(source: &str, actor: &str, title: &str) -> Value {
    json!({"kind": "feed", "source": source, "actor": actor, "title": title})
}

fn people(source: &str) -> Value {
    json!({"kind": "people", "source": source})
}

/// The handle someone typed, without the at sign and the parts of a profile address.
fn typed_handle(raw: &str) -> String {
    let raw = ui::clean_line(raw, 300);
    let raw = raw.trim_start_matches("https://bsky.app/profile/").trim_start_matches('@');
    raw.split(['/', '?']).next().unwrap_or_default().to_lowercase()
}

/// The screen's own object. Every screen is one, so this never creates anything new.
fn set(screen: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(fields) = screen.as_object_mut() {
        fields.insert(key.into(), value.into());
    }
}

impl App for Bluesky<'_> {
    fn home(&self, payload: &Value) -> Value {
        let argument = |key: &str| text(&payload["argumentValues"], key).to_owned();
        match self.command {
            "timeline" => feed("timeline", "", "Timeline"),
            "search" => {
                let mut first = people("search");
                set(&mut first, "query", ui::clean_line(&argument("searchTerm"), 300));
                set(&mut first, "server", true);
                first
            }
            "new-post" => screen("compose"),
            "notifications" => screen("notifications"),
            "recent-posts" => feed("author", &typed_handle(&argument("handle")), "Recent Posts"),
            _ => screen("home"),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = Api::new(ctx, self.preferences)?;
        if screen["searching"] == true {
            set(screen, "cursor", Value::Null);
        }
        match text(screen, "kind") {
            "feed" => load_feed(&api, screen).await,
            "thread" => load_thread(&api, screen).await,
            "people" => load_people(ctx, &api, screen).await,
            "profile" => {
                let found = api.get("app.bsky.actor.getProfile", &[("actor", text(screen, "actor"))]).await?;
                let count = |key: &str| found[key].as_f64().map(kit::grouped).unwrap_or_default();
                let counts = json!([count("followersCount"), count("followsCount"), count("postsCount")]);
                let joined = kit::moment(text(&found, "createdAt"), "%-d %B %Y");
                set(screen, "account", account(&found));
                set(screen, "counts", counts);
                set(screen, "joined", joined);
                let me = api.did().await?;
                set(screen, "me", me);
                Ok(())
            }
            "notifications" => load_notifications(&api, screen).await,
            // Signing in now shows a problem before anything was written.
            "compose" => api.did().await.map(|_| ()),
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "feed" => draw_feed(screen, view),
            "thread" => draw_thread(screen, view),
            "people" => draw_people(screen, view),
            "profile" => draw_profile(screen, view),
            "notifications" => draw_notifications(screen, view),
            "compose" => draw_compose(screen, view),
            _ => draw_home(view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = Api::new(ctx, self.preferences)?;
        match verb {
            "details" => {
                let shown = screen["details"] != true;
                set(screen, "details", shown);
                Ok(After::Redraw)
            }
            "source" => {
                let chosen = text(&payload["formValues"], "value").to_owned();
                set(screen, "source", chosen);
                set(screen, "cursor", Value::Null);
                Ok(After::Reload)
            }
            "next" => {
                set(screen, "cursor", data);
                Ok(After::Reload)
            }
            "first" => {
                set(screen, "cursor", Value::Null);
                Ok(After::Reload)
            }
            "layout" => {
                let grid = screen["grid"] != true;
                sdk::update_store(ctx, VIEWS, move |store| {
                    *store = json!({"grid": grid});
                    Ok(())
                })
                .await?;
                set(screen, "grid", grid);
                Ok(After::Redraw)
            }
            "seen" => {
                api.post("app.bsky.notification.updateSeen", json!({"seenAt": api::now()})).await?;
                tray::wake();
                Ok(After::Changed("Marked as Read".into(), String::new()))
            }
            "publish" => publish(ctx, &api, payload, screen).await,
            "like" | "repost" => react(ctx, &api, verb, &data, screen).await,
            "follow" | "mute" | "block" => relate(ctx, &api, verb, &data, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

// ---- Feeds -------------------------------------------------------------------------------------

async fn load_feed(api: &Api<'_>, screen: &mut Value) -> Result<(), Fault> {
    let (source, cursor) = (text(screen, "source").to_owned(), text(screen, "cursor").to_owned());
    let mut actor = text(screen, "actor").to_owned();
    if actor.is_empty() && source != "timeline" {
        actor = api.did().await?;
    }
    let mut pairs = vec![];
    if !cursor.is_empty() {
        pairs.push(("cursor", cursor.as_str()));
    }
    let (rows, next) = match source.as_str() {
        "timeline" => {
            pairs.push(("limit", "40"));
            let found = api.get("app.bsky.feed.getTimeline", &pairs).await?;
            (posts::feed(&found["feed"]), found["cursor"].clone())
        }
        "posts" => {
            let query = text(screen, "query").trim().to_owned();
            if query.is_empty() {
                (vec![], Value::Null)
            } else {
                pairs.extend([("q", query.as_str()), ("sort", "latest"), ("limit", "40")]);
                let found = api.get("app.bsky.feed.searchPosts", &pairs).await?;
                (array(&found["posts"]).iter().filter_map(posts::post).collect(), found["cursor"].clone())
            }
        }
        "likes" => {
            pairs.extend([("repo", actor.as_str()), ("collection", "app.bsky.feed.like"), ("limit", "25")]);
            let found = api.get("com.atproto.repo.listRecords", &pairs).await?;
            let liked: Vec<&str> = array(&found["records"]).iter().map(|r| text(&r["value"]["subject"], "uri")).filter(|u| api::post_link(u).is_some()).collect();
            (posts_by_address(api, &liked).await?, found["cursor"].clone())
        }
        _ => {
            pairs.extend([("actor", actor.as_str()), ("limit", "30")]);
            let found = api.get("app.bsky.feed.getAuthorFeed", &pairs).await?;
            (posts::feed(&found["feed"]), found["cursor"].clone())
        }
    };
    let me = api.did().await?;
    set(screen, "me", me);
    set(screen, "rows", rows);
    set(screen, "following", next);
    Ok(())
}

/// The posts that still exist, in the order asked for.
async fn posts_by_address(api: &Api<'_>, uris: &[&str]) -> Result<Vec<Value>, Fault> {
    let mut found = vec![];
    for group in uris.chunks(25) {
        let pairs: Vec<(&str, &str)> = group.iter().map(|uri| ("uris", *uri)).collect();
        let answer = api.get("app.bsky.feed.getPosts", &pairs).await?;
        found.extend(array(&answer["posts"]).iter().filter_map(posts::post));
    }
    let place = |post: &Value| uris.iter().position(|uri| *uri == text(post, "uri"));
    found.sort_by_key(place);
    Ok(found)
}

/// Actions on an account, used on people and on the authors of posts.
fn relation_actions(who: &Value, me: &str, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    let (did, shown) = (text(who, "did"), name(who));
    if !did.is_empty() && did != me {
        let (blocking, muted) = (who["blocking"].is_string(), who["muted"] == true);
        ids.push(view.action(&format!("{} {shown}", if who["following"].is_string() { "Unfollow" } else { "Follow" }), "follow", who.clone()));
        ids.push(view.action(&format!("{} {shown}", if muted { "Unmute" } else { "Mute" }), "mute", who.clone()));
        ids.push(if blocking {
            view.action(&format!("Unblock {shown}"), "block", who.clone())
        } else {
            kit::danger(view, &format!("Block {shown}"), "block", who.clone())
        });
    }
    ids
}

fn post_actions(post: &Value, screen: &Value, opened: bool, view: &mut View) -> Vec<String> {
    let author = &post["author"];
    let mut ids = vec![];
    if !opened {
        ids.push(view.action("Open Conversation", "push", json!({"kind": "thread", "uri": post["uri"]})));
    }
    let subject = json!({"uri": post["uri"], "cid": post["cid"], "like": post["like"], "repost": post["repost"], "text": post["text"], "author": author});
    ids.push(view.action(if post["like"].is_string() { "Unlike" } else { "Like" }, "like", subject.clone()));
    kit::key(view, "l");
    let target = json!({"uri": post["uri"], "cid": post["cid"], "root": post["root"], "author": author, "text": post["text"]});
    ids.push(view.action("Reply", "push", json!({"kind": "compose", "reply": target})));
    ids.push(view.action(if post["repost"].is_string() { "Undo Repost" } else { "Repost" }, "repost", subject));
    ids.push(view.action("Quote", "push", json!({"kind": "compose", "quote": target})));
    if post["quote"].is_object() {
        ids.push(view.action("Open Quoted Post", "push", json!({"kind": "thread", "uri": post["quote"]["uri"]})));
    }
    if let Some(link) = post["external"][0].as_str() {
        ids.push(view.action("Open Link", "open", link));
    }
    if let Some(link) = api::post_link(text(post, "uri")) {
        ids.push(view.action("Open in Browser", "open", link.as_str()));
        ids.push(kit::copy(view, "Copy Link", &link, "Link copied"));
    }
    ids.push(kit::copy(view, "Copy Text", text(post, "text"), "Text copied"));
    ids.push(view.action(&format!("Profile of {}", name(author)), "push", json!({"kind": "profile", "actor": author["did"]})));
    ids.push(view.action(&format!("Posts Liked by {}", name(author)), "push", feed("likes", text(author, "did"), "Liked Posts")));
    ids.extend(relation_actions(author, text(screen, "me"), view));
    ids.push(view.action(if screen["details"] == true { "Hide Details" } else { "Show Details" }, "details", Value::Null));
    ids
}

fn post_row(post: &Value, screen: &Value, opened: bool, extra: &[String], view: &mut View) -> Value {
    let author = &post["author"];
    let mut actions = post_actions(post, screen, opened, view);
    actions.extend_from_slice(extra);
    let (likes, reposts, replies) = (kit::show(&post["likes"]), kit::show(&post["reposts"]), kit::show(&post["replies"]));
    let details = screen["details"] == true;
    let body = ui::clean_line(text(post, "text"), 300);
    let fallback = if array(&post["pictures"]).is_empty() { "Post without text" } else { "Picture" };
    let mut accessories = vec![];
    if !details {
        accessories.push(tag(text(post, "reason"), "secondary"));
        accessories.push(note(format!("{} {likes}", if post["like"].is_string() { "♥" } else { "♡" })));
        accessories.push(note(format!("⟳ {reposts}")));
    }
    accessories.push(note(posts::ago(text(post, "at"))));
    let mut item = Row {
        id: text(post, "uri"),
        title: if body.is_empty() { fallback } else { &body },
        subtitle: name(author),
        icon: avatar(author),
        accessories,
        keywords: vec![name(author).into(), text(author, "handle").into()],
        actions,
    }
    .build();
    if details {
        let rows = [
            ("Author", format!("{} @{}", name(author), address(author))),
            ("Posted", kit::moment(text(post, "at"), "%-d %b %Y, %H:%M")),
            ("In Feed", text(post, "reason").to_owned()),
            ("Likes", likes),
            ("Reposts", reposts),
            ("Replies", replies),
        ];
        kit::aside(&mut item, &posts::markdown(post), &rows);
    }
    item
}

fn avatar(who: &Value) -> Value {
    match who["avatar"].as_str() {
        Some(link) => json!({"source": link, "mask": "circle", "fallback": "raycast-person"}),
        None => icon("person", "secondary"),
    }
}

/// Moves between pages of a feed. The rows of one page replace those of the last.
fn paging(screen: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    if screen["following"].as_str().is_some_and(|c| !c.is_empty()) {
        ids.push(view.action("Next Page", "next", screen["following"].clone()));
    }
    if screen["cursor"].is_string() {
        ids.push(view.action("First Page", "first", Value::Null));
    }
    ids.push(view.action("Home", "push", json!({"kind": "home"})));
    ids.push(kit::refresh(view));
    ids
}

fn draw_feed(screen: &Value, view: &mut View) -> Page {
    let extra = paging(screen, view);
    let mut rows: Vec<Value> = array(&screen["rows"]).iter().take(kit::ROWS).map(|post| post_row(post, screen, false, &extra, view)).collect();
    if rows.is_empty() {
        let hint = if screen["server"] == true && text(screen, "query").trim().is_empty() { "Type to search posts." } else { "Nothing to show here." };
        rows.push(ui::empty("List.EmptyView", "No Posts", hint, &extra));
    }
    let title = Some(text(screen, "title")).filter(|t| !t.is_empty()).unwrap_or("Search");
    let mut props = json!({"searchBarPlaceholder": "Filter these posts", "isShowingDetail": screen["details"] == true && !array(&screen["rows"]).is_empty()});
    if screen["server"] == true {
        searchable(&mut props, screen, view, "Search posts");
    }
    Page::new(title, kit::list(rows, props))
}

/// The search field of the search command, which looks for people or for posts.
fn searchable(props: &mut Value, screen: &Value, view: &mut View, hint: &str) {
    let source = text(screen, "source");
    set(props, "__hasServerSearch", true);
    set(props, "filtering", false);
    set(props, "searchBarPlaceholder", hint);
    set(props, "searchText", text(screen, "query"));
    set(props, "searchBarAccessory", view.dropdown("Search For", source, "source", [("search", "People"), ("posts", "Posts")].into_iter()));
}

// ---- One conversation --------------------------------------------------------------------------

async fn load_thread(api: &Api<'_>, screen: &mut Value) -> Result<(), Fault> {
    let found = api.get("app.bsky.feed.getPostThread", &[("uri", text(screen, "uri")), ("depth", "1"), ("parentHeight", "10")]).await?;
    let thread = &found["thread"];
    if thread["$type"] == "app.bsky.feed.defs#blockedPost" {
        return Err(Fault::titled("Blocked", "You and the author cannot see each other's posts."));
    }
    let Some(main) = posts::post(&thread["post"]) else {
        return Err(Fault::titled("Not Found", "This post was deleted or cannot be shown."));
    };
    let mut above = vec![];
    let mut parent = &thread["parent"];
    while let Some(post) = posts::post(&parent["post"]).filter(|_| above.len() < 10) {
        above.push(post);
        parent = &parent["parent"];
    }
    above.reverse();
    let below: Vec<Value> = array(&thread["replies"]).iter().filter_map(|reply| posts::post(&reply["post"])).take(60).collect();
    let me = api.did().await?;
    if screen["details"].is_null() {
        set(screen, "details", true);
    }
    set(screen, "me", me);
    set(screen, "main", main);
    set(screen, "above", above);
    set(screen, "below", below);
    Ok(())
}

fn draw_thread(screen: &Value, view: &mut View) -> Page {
    let extra = [view.action("Home", "push", json!({"kind": "home"})), kit::refresh(view)];
    let mut sections = vec![];
    sections.push(ui::section("Post", vec![post_row(&screen["main"], screen, true, &extra, view)]));
    for (title, key) in [("Earlier", "above"), ("Replies", "below")] {
        let rows: Vec<Value> = array(&screen[key]).iter().map(|post| post_row(post, screen, false, &extra, view)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    let props = json!({"searchBarPlaceholder": "Filter this conversation", "isShowingDetail": screen["details"] == true});
    Page::new("Conversation", kit::list(sections, props))
}

// ---- People ------------------------------------------------------------------------------------

async fn load_people(ctx: &ExtensionContext, api: &Api<'_>, screen: &mut Value) -> Result<(), Fault> {
    let grid = sdk::read_store(ctx, VIEWS).await?["grid"] == true;
    set(screen, "grid", grid);
    let source = text(screen, "source").to_owned();
    // The search command can switch between people and posts.
    if source == "posts" {
        return load_feed(api, screen).await;
    }
    let cursor = text(screen, "cursor").to_owned();
    let query = text(screen, "query").trim().to_owned();
    let (method, key, mut pairs) = match source.as_str() {
        "mutes" => ("app.bsky.graph.getMutes", "mutes", vec![("limit", "100")]),
        "blocks" => ("app.bsky.graph.getBlocks", "blocks", vec![("limit", "100")]),
        _ => ("app.bsky.actor.searchActors", "actors", vec![("limit", "50"), ("q", query.as_str())]),
    };
    let me = api.did().await?;
    set(screen, "me", me);
    if key == "actors" && query.is_empty() {
        set(screen, "people", json!([]));
        set(screen, "following", Value::Null);
        return Ok(());
    }
    if !cursor.is_empty() && key != "actors" {
        pairs.push(("cursor", cursor.as_str()));
    }
    let found = api.get(method, &pairs).await?;
    let people: Vec<Value> = array(&found[key]).iter().take(kit::ROWS).map(account).filter(|a| !text(a, "did").is_empty()).collect();
    let next = if key == "actors" { Value::Null } else { found["cursor"].clone() };
    set(screen, "people", people);
    set(screen, "following", next);
    Ok(())
}

fn person_actions(who: &Value, me: &str, view: &mut View) -> Vec<String> {
    let (did, link) = (text(who, "did"), api::profile_link(address(who)));
    let mut ids = vec![
        view.action("Recent Posts", "push", feed("author", did, name(who))),
        view.action("Liked Posts", "push", feed("likes", did, "Liked Posts")),
        view.action("Open in Browser", "open", link.as_str()),
    ];
    ids.extend(relation_actions(who, me, view));
    ids.push(kit::copy(view, "Copy Handle", address(who), "Handle copied"));
    ids.push(kit::copy(view, "Copy Profile Link", &link, "Link copied"));
    ids
}

fn standing(who: &Value) -> Vec<Value> {
    let marks = [
        (who["blocking"].is_string(), "Blocked", "red"),
        (who["muted"] == true, "Muted", "orange"),
        (who["following"].is_string(), "Following", "blue"),
        (who["follows"] == true, "Follows You", "green"),
    ];
    marks.into_iter().filter(|(on, ..)| *on).map(|(_, label, color)| tag(label, color)).collect()
}

fn draw_people(screen: &Value, view: &mut View) -> Page {
    let source = text(screen, "source");
    if source == "posts" {
        return draw_feed(screen, view);
    }
    let grid = screen["grid"] == true;
    let mut extra = vec![view.action(if grid { "Show as List" } else { "Show as Grid" }, "layout", Value::Null)];
    extra.extend(paging(screen, view));
    let kind = if grid { "Grid" } else { "List" };
    let mut rows = vec![];
    for who in array(&screen["people"]) {
        let mut ids = vec![view.action("Open Profile", "push", json!({"kind": "profile", "actor": who["did"]}))];
        ids.extend(person_actions(who, text(screen, "me"), view));
        ids.extend_from_slice(&extra);
        let handle = format!("@{}", address(who));
        rows.push(if grid {
            let content = who["avatar"].as_str().map_or(json!({"source": "raycast-person"}), |link| json!({"source": link}));
            ui::node("Grid.Item", json!({"id": who["did"], "title": name(who), "subtitle": handle, "content": content, "keywords": [handle], "actionIds": ids}), vec![])
        } else {
            Row { id: text(who, "did"), title: name(who), subtitle: &handle, icon: avatar(who), accessories: standing(who), keywords: vec![handle.clone()], actions: ids }.build()
        });
    }
    let (title, hint, none) = match source {
        "mutes" => ("Muted Accounts", "Filter muted accounts", "You have not muted anyone."),
        "blocks" => ("Blocked Accounts", "Filter blocked accounts", "You have not blocked anyone."),
        _ if text(screen, "query").trim().is_empty() => ("Search", "Search people", "Type a name or handle."),
        _ => ("Search", "Search people", "No account matches."),
    };
    if rows.is_empty() {
        rows.push(ui::empty(&format!("{kind}.EmptyView"), "No Accounts", none, &extra));
    }
    let mut props = json!({"searchBarPlaceholder": hint});
    if screen["server"] == true {
        searchable(&mut props, screen, view, hint);
    }
    Page::new(title, ui::node(kind, props, rows))
}

fn draw_profile(screen: &Value, view: &mut View) -> Page {
    let who = &screen["account"];
    let mut actions = person_actions(who, text(screen, "me"), view);
    actions.push(kit::refresh(view));
    let picture = who["avatar"].as_str().map(|link| format!("![Avatar]({link})\n\n")).unwrap_or_default();
    let about = ui::escape_markdown(text(who, "about")).replace('\n', "  \n");
    let markdown = format!("{picture}# {}\n\n@{}\n\n{about}", ui::escape_markdown(name(who)), ui::escape_markdown(address(who)));
    let standing: Vec<String> = standing(who).iter().map(|t| text(&t["tag"], "value").to_owned()).collect();
    let count = |index: usize| screen["counts"][index].as_str().unwrap_or_default().to_owned();
    let rows = [
        ("Followers", count(0)),
        ("Following", count(1)),
        ("Posts", count(2)),
        ("Joined", text(screen, "joined").to_owned()),
        ("Relationship", standing.join(", ")),
    ];
    Page::new(name(who), kit::detail(&markdown, &rows, actions))
}

// ---- Notifications -----------------------------------------------------------------------------

fn happened(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "like" => ("liked your post", "heart"),
        "repost" => ("reposted your post", "arrow-right"),
        "follow" => ("followed you", "person"),
        "mention" => ("mentioned you", "person"),
        "reply" => ("replied to you", "message"),
        "quote" => ("quoted you", "message"),
        "starterpack-joined" => ("joined with your starter pack", "star"),
        "like-via-repost" => ("liked your repost", "heart"),
        "repost-via-repost" => ("reposted your repost", "arrow-right"),
        "verified" => ("verified you", "check-circle"),
        "unverified" => ("withdrew your verification", "warning"),
        "subscribed-post" => ("posted", "message"),
        _ => ("did something new", "circle"),
    }
}

/// What a notification says and which post it is about, if any.
fn notice(raw: &Value) -> Option<Value> {
    let uri = text(raw, "uri");
    let who = account(&raw["author"]);
    if uri.is_empty() || text(&who, "did").is_empty() {
        return None;
    }
    let about = [uri, text(raw, "reasonSubject")].into_iter().find(|u| api::post_link(u).is_some());
    Some(json!({
        "uri": uri, "reason": raw["reason"], "read": raw["isRead"] == true, "at": text(raw, "indexedAt"),
        "author": who, "about": about, "text": ui::bounded(text(&raw["record"], "text"), 1000),
    }))
}

async fn load_notifications(api: &Api<'_>, screen: &mut Value) -> Result<(), Fault> {
    let mut pairs = vec![("limit", "50")];
    let cursor = text(screen, "cursor").to_owned();
    if !cursor.is_empty() {
        pairs.push(("cursor", cursor.as_str()));
    }
    let found = api.get("app.bsky.notification.listNotifications", &pairs).await?;
    let mut rows: Vec<Value> = array(&found["notifications"]).iter().filter_map(notice).collect();
    // A like or a repost does not say what the post was.
    let mut wanted: Vec<&str> = rows.iter().filter(|r| text(r, "text").is_empty()).filter_map(|r| r["about"].as_str()).collect();
    wanted.sort_unstable();
    wanted.dedup();
    let known = posts_by_address(api, &wanted).await.unwrap_or_default();
    for row in &mut rows {
        let about = known.iter().find(|post| post["uri"] == row["about"]).map(|post| post["text"].clone());
        if let Some(about) = about.filter(|_| text(row, "text").is_empty()) {
            set(row, "text", about);
        }
    }
    set(screen, "notices", rows);
    set(screen, "following", found["cursor"].clone());
    let me = api.did().await?;
    set(screen, "me", me);
    Ok(())
}

fn draw_notifications(screen: &Value, view: &mut View) -> Page {
    let notices = array(&screen["notices"]);
    let mut extra = vec![];
    if notices.iter().any(|n| n["read"] != true) {
        extra.push(view.action("Mark All as Read", "seen", Value::Null));
    }
    extra.extend(paging(screen, view));
    let mut sections = vec![];
    for (title, read) in [("New", false), ("Earlier", true)] {
        let mut rows = vec![];
        for entry in notices.iter().filter(|n| (n["read"] == true) == read) {
            let (who, (what, mark)) = (&entry["author"], happened(text(entry, "reason")));
            let mut ids = vec![];
            if let Some(about) = entry["about"].as_str() {
                ids.push(view.action("Open Conversation", "push", json!({"kind": "thread", "uri": about})));
                if let Some(link) = api::post_link(about) {
                    ids.push(view.action("Open Post in Browser", "open", link));
                }
            }
            ids.push(view.action("Open Profile", "push", json!({"kind": "profile", "actor": who["did"]})));
            ids.extend(person_actions(who, text(screen, "me"), view));
            ids.extend_from_slice(&extra);
            let line = format!("{} {what}", name(who));
            rows.push(
                Row {
                    id: text(entry, "uri"),
                    title: &line,
                    subtitle: text(entry, "text"),
                    icon: icon(mark, if read { "secondary" } else { "blue" }),
                    accessories: vec![note(posts::ago(text(entry, "at")))],
                    keywords: vec![text(who, "handle").into()],
                    actions: ids,
                }
                .build(),
            );
        }
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No Notifications", "Likes, replies and new followers appear here.", &extra));
    }
    Page::new("Notifications", kit::list(sections, json!({"searchBarPlaceholder": "Filter notifications"})))
}

// ---- Home --------------------------------------------------------------------------------------

fn draw_home(view: &mut View) -> Page {
    let mut search = people("search");
    set(&mut search, "server", true);
    let groups = [
        (
            "Read",
            vec![
                ("Timeline", "Posts from the accounts you follow", "document", feed("timeline", "", "Timeline")),
                ("Notifications", "Likes, replies and new followers", "circle", screen("notifications")),
                ("Search", "People and posts", "magnifyingglass", search),
            ],
        ),
        (
            "You",
            vec![
                ("New Post", "Write something", "plus", screen("compose")),
                ("My Posts", "What you posted lately", "person", feed("author", "", "My Posts")),
                ("My Likes", "Posts you liked", "heart", feed("likes", "", "My Likes")),
            ],
        ),
        (
            "Privacy",
            vec![
                ("Muted Accounts", "Hidden from you without their knowledge", "minus", people("mutes")),
                ("Blocked Accounts", "Cannot see or answer you", "xmark", people("blocks")),
            ],
        ),
    ];
    let sections = groups
        .into_iter()
        .map(|(title, entries)| {
            let rows = entries
                .into_iter()
                .map(|(name, about, mark, target)| {
                    let actions = vec![view.action("Open", "push", target), view.action("Open Bluesky in Browser", "open", "https://bsky.app")];
                    Row { id: name, title: name, subtitle: about, icon: icon(mark, "blue"), actions, ..Row::default() }.build()
                })
                .collect();
            ui::section(title, rows)
        })
        .collect();
    Page::new("Bluesky", kit::list(sections, json!({"searchBarPlaceholder": "Where to?"})))
}

// ---- Writing -----------------------------------------------------------------------------------

/// A new field after each post, so that the text just published does not stay in the form.
fn post_field(screen: &Value) -> String {
    format!("text-{}", screen["round"].as_u64().unwrap_or(0))
}

fn draw_compose(screen: &Value, view: &mut View) -> Page {
    let (reply, quote) = (&screen["reply"], &screen["quote"]);
    let (title, target) = if reply.is_object() { ("Reply", reply) } else if quote.is_object() { ("Quote", quote) } else { ("New Post", &Value::Null) };
    let mut fields = vec![];
    if target.is_object() {
        let body = format!("{}: {}", name(&target["author"]), ui::clean_line(text(target, "text"), 500));
        fields.push(kit::describe(if title == "Reply" { "Answering" } else { "Quoting" }, &body));
    }
    let extra = json!({"placeholder": "Up to 300 characters. Links, @handles and #tags become links.", "required": true});
    fields.push(kit::field("TextArea", &post_field(screen), "Text", screen, json!(""), extra));
    let submit = view.submit("Publish", "publish", Value::Null);
    Page::new(title, kit::form(fields, vec![submit]))
}

async fn facets(api: &Api<'_>, raw: &str) -> Vec<Value> {
    let mut found = vec![];
    for (start, end, mark) in posts::marks(raw).into_iter().take(50) {
        let feature = match mark {
            Mark::Link(link) => json!({"$type": "app.bsky.richtext.facet#link", "uri": link}),
            Mark::Tag(tag) => json!({"$type": "app.bsky.richtext.facet#tag", "tag": tag}),
            Mark::Mention(handle) => {
                // An unknown handle stays plain text.
                let Ok(known) = api.get("com.atproto.identity.resolveHandle", &[("handle", &handle)]).await else { continue };
                if !text(&known, "did").starts_with("did:") {
                    continue;
                }
                json!({"$type": "app.bsky.richtext.facet#mention", "did": known["did"]})
            }
        };
        found.push(json!({"index": {"byteStart": start, "byteEnd": end}, "features": [feature]}));
    }
    found
}

async fn publish(ctx: &ExtensionContext, api: &Api<'_>, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let field = post_field(screen);
    let body = text(&payload["formValues"], &field).replace("\r\n", "\n").trim().to_owned();
    if let Err(problem) = posts::check(&body) {
        return Err(kit::invalid(screen, payload, &[(&field, problem)]));
    }
    kit::typed(screen, payload);
    let mut record = json!({"text": body});
    let strong = |target: &Value| json!({"uri": target["uri"], "cid": target["cid"]});
    let mut kind = "post";
    if screen["reply"].is_object() {
        kind = "reply";
        set(&mut record, "reply", json!({"root": screen["reply"]["root"], "parent": strong(&screen["reply"])}));
    } else if screen["quote"].is_object() {
        kind = "quote";
        set(&mut record, "embed", json!({"$type": "app.bsky.embed.record", "record": strong(&screen["quote"])}));
    }
    if !kit::confirm(ctx, &format!("Publish this {kind}?"), &format!("Everyone on Bluesky can read it.\n\n{body}"), "Publish").await? {
        return Ok(After::Stay);
    }
    let links = facets(api, &body).await;
    if !links.is_empty() {
        set(&mut record, "facets", links);
    }
    api.create("app.bsky.feed.post", record).await?;
    let round = screen["round"].as_u64().unwrap_or(0) + 1;
    set(screen, "round", round);
    set(screen, "values", Value::Null);
    Ok(if kind == "post" { After::Said("Published".into(), String::new()) } else { After::Done("Published".into(), String::new()) })
}

/// Changes one field of every copy of a post, or of its author, on this screen.
fn patch(screen: &mut Value, matches: &dyn Fn(&Value) -> bool, change: &dyn Fn(&mut Value)) {
    match screen {
        Value::Array(entries) => entries.iter_mut().for_each(|entry| patch(entry, matches, change)),
        Value::Object(_) => {
            if matches(screen) {
                change(screen);
            }
            screen.as_object_mut().into_iter().flatten().for_each(|(_, entry)| patch(entry, matches, change));
        }
        _ => {}
    }
}

/// Likes or reposts, or takes that back.
async fn react(ctx: &ExtensionContext, api: &Api<'_>, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let subject = json!({"uri": data["uri"], "cid": data["cid"]});
    let counter = if verb == "like" { "likes" } else { "reposts" };
    let record = if let Some(made) = data[verb].as_str() {
        api.delete(made).await?;
        Value::Null
    } else {
        if verb == "repost" {
            let message = format!("Your followers will see this post by {}.\n\n{}", name(&data["author"]), text(data, "text"));
            if !kit::confirm(ctx, "Repost this post?", &message, "Repost").await? {
                return Ok(After::Stay);
            }
        }
        api.create(&format!("app.bsky.feed.{verb}"), json!({"subject": subject})).await?["uri"].clone()
    };
    let said = match (verb, record.is_null()) {
        ("like", false) => "Liked",
        ("like", true) => "Like Removed",
        (_, false) => "Reposted",
        (_, true) => "Repost Removed",
    };
    // The server needs a moment to count this, so asking again now would show the old state.
    patch(screen, &|entry| entry["uri"] == data["uri"] && entry[counter].is_u64(), &|entry| {
        let count = entry[counter].as_u64().unwrap_or(0);
        set(entry, counter, if record.is_null() { count.saturating_sub(1) } else { count.saturating_add(1) });
        set(entry, verb, record.clone());
    });
    Ok(After::Said(said.into(), String::new()))
}

/// Follows, mutes or blocks an account, or takes that back.
async fn relate(ctx: &ExtensionContext, api: &Api<'_>, verb: &str, who: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (did, shown) = (text(who, "did").to_owned(), name(who));
    let mut record = Value::Null;
    let (key, on, said) = match verb {
        "mute" => {
            let on = who["muted"] != true;
            let method = if on { "app.bsky.graph.muteActor" } else { "app.bsky.graph.unmuteActor" };
            api.post(method, json!({"actor": did})).await?;
            ("muted", on, if on { "Muted" } else { "No Longer Muted" })
        }
        _ => {
            let key = if verb == "follow" { "following" } else { "blocking" };
            if verb == "block" {
                let (title, message, button) = if who[key].is_string() {
                    (format!("Unblock {shown}?"), "They will be able to see and answer your posts again.", "Unblock")
                } else {
                    (format!("Block {shown}?"), "You will not see each other's posts. Blocks on Bluesky are public.", "Block")
                };
                if !kit::confirm(ctx, &title, message, button).await? {
                    return Ok(After::Stay);
                }
            }
            if let Some(made) = who[key].as_str() {
                api.delete(made).await?;
            } else {
                record = api.create(&format!("app.bsky.graph.{verb}"), json!({"subject": did})).await?["uri"].clone();
            }
            let on = record.is_string();
            (key, on, match (verb, on) {
                ("follow", true) => "Following",
                ("follow", false) => "No Longer Following",
                (_, true) => "Blocked",
                (_, false) => "Unblocked",
            })
        }
    };
    let value = if verb == "mute" { json!(on) } else { record };
    patch(screen, &|entry| entry["did"] == did.as_str() && entry["handle"].is_string(), &|entry| set(entry, key, value.clone()));
    Ok(After::Said(said.into(), shown.to_owned()))
}

// ---- Menu bar ----------------------------------------------------------------------------------

pub struct Bell;

impl Source for Bell {
    const KEY: &'static str = "menu-bar-notifications";
    const NAME: &'static str = "Bluesky";
    const EVERY: Duration = Duration::from_secs(300);

    async fn build(ctx: &ExtensionContext, _: &Value) -> Result<Option<Menu>, String> {
        let api = Api::saved(ctx);
        let unread = api.get("app.bsky.notification.getUnreadCount", &[]).await?["count"].as_u64().unwrap_or(0);
        let found = api.get("app.bsky.notification.listNotifications", &[("limit", "10")]).await?;
        let mut menu = Menu::named(&format!("Bluesky: {unread} unread"));
        if unread > 0 {
            menu.title = unread.to_string();
        }
        menu.label(&match unread {
            0 => "No new notifications".to_owned(),
            1 => "1 new notification".to_owned(),
            many => format!("{many} new notifications"),
        });
        for entry in array(&found["notifications"]).iter().filter_map(notice).filter(|n| n["read"] != true) {
            let who = &entry["author"];
            let link = entry["about"].as_str().and_then(api::post_link).unwrap_or_else(|| api::profile_link(address(who)));
            menu.action(&format!("{} {}", name(who), happened(text(&entry, "reason")).0), json!({"open": link}));
        }
        menu.separator();
        for (title, command) in [("Home", "home"), ("Timeline", "timeline"), ("Notifications", "notifications"), ("Search", "search"), ("New Post", "new-post"), ("Recent Posts", "recent-posts")] {
            menu.command(title, command);
        }
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, _: &Value, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, text(data, "open")).await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "menu-bar-notifications" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        // Background work gets no settings, so the sign-in has to be saved now.
        Api::new(ctx, &payload["preferences"])?.session(None).await?;
        return tray::enable::<Bell>(ctx, &json!({})).await;
    }
    kit::serve(&Bluesky { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_are_read_from_what_people_type() {
        for (raw, handle) in [("@Me.Example ", "me.example"), ("https://bsky.app/profile/a.example/post/1", "a.example"), ("", ""), ("мир", "мир")] {
            assert_eq!(typed_handle(raw), handle);
        }
    }

    #[test]
    fn a_change_reaches_every_copy_of_a_post() {
        let mut shown = json!({"kind": "thread", "main": {"uri": "a", "likes": 0}, "below": [{"uri": "b", "likes": 1}, {"uri": "a", "likes": 0}]});
        patch(&mut shown, &|e| e["uri"] == "a" && e["likes"].is_u64(), &|e| set(e, "likes", 1));
        assert_eq!(shown, json!({"kind": "thread", "main": {"uri": "a", "likes": 1}, "below": [{"uri": "b", "likes": 1}, {"uri": "a", "likes": 1}]}));
    }

    #[test]
    fn a_notification_leads_to_the_post_it_is_about() {
        let raw = |reason: &str, uri: &str| json!({
            "uri": uri, "reason": reason, "reasonSubject": "at://did:plc:me/app.bsky.feed.post/1",
            "author": {"did": "did:plc:a", "handle": "a.example"}, "record": {}, "isRead": false,
        });
        assert_eq!(notice(&raw("like", "at://did:plc:a/app.bsky.feed.like/1")).unwrap()["about"], "at://did:plc:me/app.bsky.feed.post/1");
        assert_eq!(notice(&raw("reply", "at://did:plc:a/app.bsky.feed.post/9")).unwrap()["about"], "at://did:plc:a/app.bsky.feed.post/9");
        assert!(notice(&json!({"uri": "x"})).is_none() && notice(&json!(null)).is_none());
        assert_eq!(happened("something-new").0, "did something new");
    }
}
