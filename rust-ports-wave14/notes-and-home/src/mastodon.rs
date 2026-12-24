//! Mastodon: timelines, posting and the notification menu. The user signs in on the page of
//! their own server and pastes the code it shows; the token stays in the system's vault.
use crate::{
    shared::{self, Failure, ACTION, DISPOSE, RUN},
    tray::Menu,
    vault,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{multipart, Method};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::{self, Body, Request};

const NAME: &str = "Mastodon";
const VAULT: &str = "mastodon";
/// Makes the server show the code on its own page instead of sending it to a web address.
const REDIRECT: &str = "urn:ietf:wg:oauth:2.0:oob";
const SCOPES: &str = "read:statuses read:bookmarks read:accounts read:favourites read:notifications \
    write:favourites write:media write:bookmarks write:statuses write:notifications";
const VISIBILITY: [(&str, &str); 4] =
    [("public", "🌎 Public"), ("unlisted", "🔓 Unlisted"), ("private", "🔒 Followers"), ("direct", "✉️ Mentioned people")];
const BIGGEST_FILE: u64 = 100 * 1024 * 1024;
const MOST_FILES: usize = 16;

// ---------------------------------------------------------------- account

/// `mastodon.social`, also when the user typed a full address.
fn instance(prefs: &Value) -> Result<String, String> {
    let typed = ui::text(prefs, "instance").trim();
    if typed.is_empty() {
        return Err("Add the address of your Mastodon server in the extension settings, for example mastodon.social.".into());
    }
    let bare = typed.split_once("://").map_or(typed, |(_, rest)| rest);
    let bare = bare.split('/').next().unwrap_or_default().rsplit('@').next().unwrap_or_default();
    let wrong = "This is not a server address. Write it like mastodon.social in the extension settings.";
    let url = url::Url::parse(&format!("https://{bare}")).map_err(|_| wrong)?;
    let host = url.host_str().filter(|h| h.contains('.') || *h == "localhost").ok_or(wrong)?;
    Ok(url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
}

struct Api {
    host: String,
    token: String,
    id: String,
    name: String,
}

impl Api {
    /// The signed-in account, or `None` when the user has to sign in first.
    async fn load(ctx: &ExtensionContext, host: &str) -> Result<Option<Self>, String> {
        let saved = vault::load(ctx, VAULT).await?[host].clone();
        let field = |key| ui::text(&saved, key).to_owned();
        let api = Self { host: host.to_owned(), token: field("token"), id: field("id"), name: field("acct") };
        Ok(Some(api).filter(|api| !api.token.is_empty()))
    }

    fn request(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("https://{}{path}", self.host)).bearer(&self.token)
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        shared::json(self.request(method, path).body(body.map_or(Body::Empty, Body::Json)), NAME, &[&self.token]).await
    }

    async fn get(&self, path: &str) -> Result<Value, Failure> {
        self.send(Method::GET, path, None).await
    }

    fn who(&self) -> String {
        format!("@{}@{}", self.name, self.host)
    }
}

/// Changes what the vault holds for one server.
async fn remember(ctx: &ExtensionContext, host: &str, change: impl FnOnce(&mut Value)) -> Result<(), String> {
    let mut all = vault::load(ctx, VAULT).await?;
    if !all[host].is_object() {
        all[host] = json!({});
    }
    change(&mut all[host]);
    vault::save(ctx, VAULT, all).await
}

/// Opens the server's sign-in page. The first time Tezbar introduces itself to the server.
async fn authorize(ctx: &ExtensionContext, host: &str) -> Result<(), String> {
    let saved = vault::load(ctx, VAULT).await?[host].clone();
    let mut client = ui::text(&saved, "client_id").to_owned();
    if client.is_empty() {
        let body = json!({"client_name": "Tezbar", "redirect_uris": REDIRECT, "scopes": SCOPES});
        let app = shared::json(Request::post(format!("https://{host}/api/v1/apps"), body), NAME, &[]).await?;
        client = ui::text(&app, "client_id").to_owned();
        if client.is_empty() {
            return Err("This server did not answer like Mastodon. Check its address in the extension settings.".into());
        }
        remember(ctx, host, |entry| {
            entry["client_id"] = app["client_id"].clone();
            entry["client_secret"] = app["client_secret"].clone();
        })
        .await?;
    }
    let page = format!(
        "https://{host}/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}",
        sdk::encode_component(&client),
        sdk::encode_component(REDIRECT),
        sdk::encode_component(SCOPES),
    );
    ui::open_url(ctx, &page).await.map(|_| ())
}

async fn sign_in(ctx: &ExtensionContext, host: &str, code: &str) -> Result<String, String> {
    if code.is_empty() {
        return Err("Paste the code from the sign-in page first".into());
    }
    let saved = vault::load(ctx, VAULT).await?[host].clone();
    let secret = ui::text(&saved, "client_secret");
    let form = json!({
        "grant_type": "authorization_code", "client_id": saved["client_id"], "client_secret": secret,
        "redirect_uri": REDIRECT, "code": code, "scope": SCOPES,
    });
    let answer = match shared::json(Request::post(format!("https://{host}/oauth/token"), form), NAME, &[secret, code]).await {
        Ok(answer) => answer,
        Err(failure) if matches!(failure.status, 400 | 401) => {
            // The server may also have forgotten the app, so the next try introduces it again.
            remember(ctx, host, |entry| *entry = json!({})).await?;
            return Err("The server did not accept this code. Open the sign-in page again for a new one.".into());
        }
        Err(failure) => return Err(failure.into()),
    };
    let token = ui::text(&answer, "access_token").to_owned();
    if token.is_empty() {
        return Err("The server did not finish the sign-in. Try again.".into());
    }
    let api = Api { host: host.to_owned(), token: token.clone(), id: String::new(), name: String::new() };
    let me = api.get("/api/v1/accounts/verify_credentials").await?;
    remember(ctx, host, |entry| {
        entry["token"] = json!(token);
        entry["id"] = me["id"].clone();
        entry["acct"] = me["acct"].clone();
    })
    .await?;
    Ok(ui::text(&me, "acct").to_owned())
}

/// Forgets the account here, and asks the server to withdraw the token.
async fn sign_out(ctx: &ExtensionContext, api: &Api) -> Result<(), String> {
    let saved = vault::load(ctx, VAULT).await?[&api.host].clone();
    let body = json!({"client_id": saved["client_id"], "client_secret": saved["client_secret"], "token": api.token});
    // Without a network the token is still gone from this computer.
    let _ = shared::call(Request::post(format!("https://{}/oauth/revoke", api.host), body), NAME, &[]).await;
    remember(ctx, &api.host, |entry| *entry = json!({})).await
}

fn sign_in_view(state: &mut Value, host: &str) -> Value {
    let mut view = View::default();
    if state["signing"] != true {
        let ids = [view.action("Open Sign-In Page", "authorize", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        let text = "Your browser opens the page of your server. Allow access there and copy the code it shows.";
        let root = shared::list(json!({}), vec![ui::empty("List.EmptyView", &format!("Sign in to {host}"), text, &ids)]);
        return view.finish(state, NAME, root);
    }
    view.submit("Sign In", "sign-in", Value::Null);
    view.action("Open Sign-In Page Again", "authorize", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let root = ui::node("Form", json!({}), vec![
        shared::note(host, "Allow access in the browser, then paste the code here."),
        shared::required(shared::input("PasswordField", "code", "Code", "", "")),
    ]);
    view.finish(state, NAME, root)
}

// ---------------------------------------------------------------- posts

/// What the screens need of a post. A boost becomes the post it repeats.
fn slim(status: &Value, me: &str) -> Value {
    let boosted = status["reblog"].is_object();
    let post = if boosted { &status["reblog"] } else { status };
    let person = |account: &Value| shared::line_or(ui::text(account, "display_name"), 60, ui::text(account, "acct"));
    let media: Vec<Value> = shared::rows(post, "media_attachments")
        .iter()
        .map(|m| json!({"id": m["id"], "type": m["type"], "preview": m["preview_url"], "text": shared::line_or(ui::text(m, "description"), 300, "")}))
        .collect();
    let page = [&post["url"], &post["uri"]].into_iter().filter_map(Value::as_str).find_map(web::safe_link).unwrap_or_default();
    json!({
        "id": post["id"], "url": page, "text": ui::bounded(shared::strip_html(ui::text(post, "content")).trim(), 20_000),
        "spoiler": shared::line_or(ui::text(post, "spoiler_text"), 300, ""), "sensitive": post["sensitive"],
        "visibility": post["visibility"], "created": post["created_at"],
        "favourites": post["favourites_count"], "boosts": post["reblogs_count"], "replies": post["replies_count"],
        "favourited": post["favourited"] == true, "reblogged": post["reblogged"] == true, "bookmarked": post["bookmarked"] == true,
        "acct": ui::text(&post["account"], "acct"), "name": person(&post["account"]),
        "own": !me.is_empty() && shared::plain(&post["account"]["id"]) == me,
        "by": if boosted { person(&status["account"]) } else { String::new() },
        "media": media, "poll": post["poll"].is_object(),
        "card": post["card"]["title"].as_str().map(|title| json!({"title": shared::line_or(title, 200, ""), "url": post["card"]["url"]})),
    })
}

fn markdown(post: &Value) -> String {
    let mut out = format!("**{}** {}\n\n", ui::escape_markdown(ui::text(post, "name")), ui::escape_markdown(&format!("@{}", ui::text(post, "acct"))));
    let spoiler = ui::text(post, "spoiler");
    if !spoiler.is_empty() {
        out.push_str(&format!("> {}\n\n", ui::escape_markdown(spoiler)));
    }
    out.push_str(&shared::preview(ui::text(post, "text")));
    for media in shared::rows(post, "media") {
        let text = Some(ui::text(media, "text")).filter(|t| !t.is_empty()).unwrap_or(match ui::text(media, "type") {
            "video" | "gifv" => "Video",
            "audio" => "Audio",
            _ => "Picture",
        });
        let text = ui::escape_markdown(text);
        match web::safe_link(ui::text(media, "preview")).filter(|_| post["sensitive"] != true) {
            Some(link) => out.push_str(&format!("\n\n![{text}]({})", link.replace('(', "%28").replace(')', "%29"))),
            None => out.push_str(&format!("\n\n*Attachment: {text}*")),
        }
    }
    if let Some(link) = web::safe_link(ui::text(&post["card"], "url")) {
        out.push_str(&format!("\n\n[{}]({})", ui::escape_markdown(ui::text(&post["card"], "title")), link.replace('(', "%28").replace(')', "%29")));
    }
    out
}

fn headline(post: &Value) -> String {
    let fallback = if shared::rows(post, "media").is_empty() { "Empty post" } else { "Attachment" };
    let text = Some(ui::text(post, "spoiler")).filter(|s| !s.is_empty()).unwrap_or(ui::text(post, "text"));
    shared::line_or(text, 120, fallback)
}

fn limit(payload: &Value, name: &str) -> u32 {
    shared::pref(payload, name).parse::<u32>().unwrap_or(20).clamp(1, 40)
}

fn row(view: &mut View, index: usize, post: &Value) -> Value {
    let url = ui::text(post, "url");
    let mut ids = vec![view.action("Open in Browser", "open", url), view.action("Reply", "reply", index)];
    let mut toggle = |on: bool, titles: [&str; 2], verbs: [&str; 2]| {
        let which = usize::from(on);
        ids.push(view.action(titles[which], "toggle", json!({"index": index, "do": verbs[which]})));
    };
    toggle(post["favourited"] == true, ["Favourite", "Remove Favourite"], ["favourite", "unfavourite"]);
    toggle(post["bookmarked"] == true, ["Bookmark", "Remove Bookmark"], ["bookmark", "unbookmark"]);
    if matches!(ui::text(post, "visibility"), "public" | "unlisted") {
        toggle(post["reblogged"] == true, ["Boost", "Undo Boost"], ["reblog", "unreblog"]);
    }
    ids.push(view.action("Copy Link", "copy", url));
    ids.push(view.action("Copy Text", "copy", ui::text(post, "text")));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    if post["own"] == true {
        // An edit through the API would remove the poll, so such posts are left to the website.
        if post["poll"] != true {
            ids.push(view.action("Edit Post", "edit", index));
        }
        let delete = view.action("Delete Post", "delete", index);
        shared::destructive(view, &delete);
        ids.push(delete);
    }
    let (name, acct) = (ui::text(post, "name"), ui::text(post, "acct"));
    let mut row = ui::list_item(&format!("post-{index}"), &headline(post), name, None, ids);
    row["props"]["keywords"] = json!([name, acct]);
    let label = |title: &str, text: &str| shared::label("List.Item.Detail", title, text);
    let visibility = VISIBILITY.iter().find(|(key, _)| post["visibility"] == *key).map_or("", |(_, title)| title);
    let metadata = [
        label("Boosted by", ui::text(post, "by")),
        label("Published", &shared::time_text(&post["created"])),
        label("Visible to", visibility),
        label("Replies", &shared::plain(&post["replies"])),
        label("Boosts", &shared::plain(&post["boosts"])),
        label("Favourites", &shared::plain(&post["favourites"])),
    ];
    shared::pane(&mut row, &markdown(post), metadata.into_iter().flatten().collect());
    row
}

async fn posts_view(api: &Api, command: &str, payload: &Value, state: &mut Value) -> Result<Value, Failure> {
    if !state["posts"].is_array() {
        let path = match command {
            "bookmark" => format!("/api/v1/bookmarks?limit={}", limit(payload, "bookmarkLimit")),
            "home" => format!("/api/v1/timelines/home?limit={}", limit(payload, "statusLimit")),
            _ => format!(
                "/api/v1/accounts/{}/statuses?limit={}&exclude_replies=false&exclude_reblogs=true",
                sdk::encode_component(&api.id),
                limit(payload, "statusLimit")
            ),
        };
        let answer = api.get(&path).await?;
        let found = answer.as_array().ok_or("Mastodon sent an answer that could not be read. Try again later.")?;
        state["posts"] = found.iter().map(|status| slim(status, &api.id)).collect();
    }
    let title = match command {
        "bookmark" => "Mastodon Bookmarks",
        "home" => "Mastodon Home",
        _ => "My Mastodon Posts",
    };
    let mut view = View::default();
    let posts = shared::rows(state, "posts").to_vec();
    let rows: Vec<Value> = posts.iter().enumerate().map(|(index, post)| row(&mut view, index, post)).collect();
    let showing = !rows.is_empty();
    let body = if showing {
        ui::section(&api.who(), rows)
    } else {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        ui::empty("List.EmptyView", "No posts here yet", "Press Refresh to look again.", &[refresh])
    };
    view.action("Sign Out", "sign-out", Value::Null);
    let props = json!({"searchBarPlaceholder": "Filter by words or author", "isShowingDetail": showing});
    Ok(view.finish(state, title, shared::list(props, vec![body])))
}

// ---------------------------------------------------------------- writing

fn check(id: &str, label: &str, value: bool) -> Value {
    ui::node("Form.Checkbox", json!({"id": id, "label": label, "defaultValue": value}), vec![])
}

fn post_form(api: &Api, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    // The same key on a second try tells the server that it is the same post.
    if !state["key"].is_string() {
        state["key"] = json!(shared::uuid()?);
    }
    let screen = state["screen"].clone();
    let editing = screen["kind"] == "edit";
    let full = command == "post-status" && !screen.is_object();
    let mut view = View::default();
    view.submit(if editing { "Save Post" } else { "Publish Post" }, "publish", Value::Null);
    let mut fields = vec![shared::note("Account", &api.who())];
    if screen["kind"] == "reply" {
        fields.push(shared::note("Reply to", ui::text(&screen, "who")));
    }
    let mut text = shared::input("TextArea", "status", "Text", ui::text(&screen, "text"), "What is on your mind?");
    if !full {
        text = shared::required(text);
    }
    fields.push(text);
    fields.push(shared::input("TextField", "spoiler_text", "Content Warning", ui::text(&screen, "spoiler"), "Shown instead of the text"));
    if !editing {
        let default = Some(ui::text(&screen, "visibility").to_owned()).filter(|v| !v.is_empty()).unwrap_or_else(|| shared::pref(payload, "defaultVisibility"));
        let default = if default.is_empty() { "public" } else { default.as_str() };
        fields.push(shared::choice("visibility", "Visible To", default, VISIBILITY));
    }
    if payload["preferences"]["enableMarkdown"] == true {
        fields.push(check("isMarkdown", "The text is Markdown", false));
    }
    if full {
        fields.push(ui::node("Form.FilePicker", json!({"id": "files", "title": "Attachments", "allowMultipleSelection": true, "canChooseDirectories": false}), vec![]));
        let pasted = shared::rows(state, "pasted").len();
        if pasted > 0 {
            fields.push(shared::note("From clipboard", &format!("Images: {pasted}")));
            view.action("Remove Clipboard Images", "unpaste", Value::Null);
        }
        view.action("Add Image from Clipboard", "paste", Value::Null);
        fields.push(shared::input("TextField", "description", "Attachment Text", "", "Describes a single attachment for people who cannot see it"));
        fields.push(shared::input("DatePicker", "scheduled_at", "Publish At", "", "Empty publishes now"));
    }
    fields.push(check("sensitive", "Hide attachments behind a warning", screen["sensitive"] == true));
    view.action("Open Settings", "settings", Value::Null);
    view.action("Sign Out", "sign-out", Value::Null);
    let mut root = ui::node("Form", json!({}), fields);
    if screen.is_object() {
        shared::go_back(&mut view, &mut root);
    }
    Ok(view.finish(state, if editing { "Edit Post" } else { "New Post" }, root))
}

fn file_name(path: &str) -> String {
    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    shared::line_or(&name, 60, "The file")
}

fn mime(path: &str) -> &'static str {
    let kind = Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match kind.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "avif" => "image/avif",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        _ => "application/octet-stream",
    }
}

/// Finds bad files before anything is asked or sent.
async fn check_files(files: &[String]) -> Result<(), String> {
    if files.len() > MOST_FILES {
        return Err(format!("Choose at most {MOST_FILES} files"));
    }
    for file in files {
        match tokio::fs::metadata(file).await.ok().filter(|m| m.is_file()).map(|m| m.len()) {
            None | Some(0) => return Err(format!("{} is empty or no longer there", file_name(file))),
            Some(size) if size > BIGGEST_FILE => return Err(format!("{} is larger than 100 MB", file_name(file))),
            _ => {}
        }
    }
    Ok(())
}

async fn upload(api: &Api, file: &str, description: &str) -> Result<Value, String> {
    let name = file_name(file);
    let bytes = tokio::fs::read(file).await.map_err(|_| format!("{name} could not be read"))?;
    let part = multipart::Part::bytes(bytes).file_name(name.clone()).mime_str(mime(file)).map_err(|_| "This file type is not known")?;
    let mut form = multipart::Form::new().part("file", part);
    if !description.is_empty() {
        form = form.text("description", description.to_owned());
    }
    let request = api.request(Method::POST, "/api/v2/media").body(Body::Multipart(form)).timeout(120);
    let mut media = shared::json(request, NAME, &[&api.token]).await.map_err(|failure| format!("{name} was not uploaded. {}", failure.text))?;
    let id = media["id"].clone();
    // The server answers before a video is ready; a post can use it only afterwards.
    for _ in 0..90 {
        if !media["url"].is_null() {
            return Ok(id);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        media = api.get(&format!("/api/v1/media/{}", sdk::encode_component(&shared::plain(&id)))).await?;
    }
    Err(format!("The server is still working on {name}. Try again in a minute."))
}

/// The time a post is planned for. Mastodon wants at least five minutes.
fn plan(raw: &str, now: chrono::DateTime<chrono::Local>) -> Result<Option<String>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let at = shared::typed_moment(raw).ok_or("Write the time as 2026-01-31 14:30")?;
    if at < now + chrono::Duration::minutes(5) {
        return Err("Choose a time at least five minutes from now".into());
    }
    Ok(Some(at.with_timezone(&chrono::Utc).to_rfc3339()))
}

async fn publish(ctx: &ExtensionContext, api: &Api, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let screen = state["screen"].clone();
    let editing = screen["kind"] == "edit";
    let values = &payload["formValues"];
    let text = shared::typed(payload, "status");
    let mut files: Vec<String> = shared::rows(values, "files").iter().chain(shared::rows(state, "pasted")).filter_map(Value::as_str).map(str::to_owned).collect();
    files.dedup();
    if text.is_empty() && files.is_empty() {
        return Err("Write something or attach a file first".into());
    }
    let when = plan(&shared::typed(payload, "scheduled_at"), chrono::Local::now())?;
    check_files(&files).await?;
    let mut body = json!({"status": text, "spoiler_text": shared::typed(payload, "spoiler_text"), "sensitive": values["sensitive"] == true});
    let visibility = shared::typed(payload, "visibility");
    if values["isMarkdown"] == true {
        body["content_type"] = json!("text/markdown");
    }
    let (question, detail, button) = if editing {
        ("Save the changed post?", "People who shared it are told about the change.".to_owned(), "Save Post")
    } else {
        let title = VISIBILITY.iter().find(|(key, _)| *key == visibility).map_or("🌎 Public", |(_, title)| title);
        let excerpt = shared::line_or(&text, 120, "Only attachments");
        let button = if when.is_some() { "Schedule Post" } else { "Publish Post" };
        ("Publish this post?", format!("{} · {title}\n\n{excerpt}", api.who()), button)
    };
    if !shared::confirm(ctx, question, &detail, button).await {
        return Ok(sdk::unchanged());
    }
    let answer = if editing {
        // Attachments that are not named again would be removed.
        body["media_ids"] = screen["media"].clone();
        let path = format!("/api/v1/statuses/{}", sdk::encode_component(ui::text(&screen, "id")));
        api.send(Method::PUT, &path, Some(body)).await?
    } else {
        let mut media = vec![];
        let description = if files.len() == 1 { shared::typed(payload, "description") } else { String::new() };
        for file in &files {
            media.push(upload(api, file, &description).await?);
        }
        if !media.is_empty() {
            body["media_ids"] = json!(media);
        }
        if !visibility.is_empty() {
            body["visibility"] = json!(visibility);
        }
        if screen["kind"] == "reply" {
            body["in_reply_to_id"] = screen["id"].clone();
        }
        if let Some(when) = &when {
            body["scheduled_at"] = json!(when);
        }
        let request = api.request(Method::POST, "/api/v1/statuses").header("Idempotency-Key", ui::text(state, "key")).body(Body::Json(body));
        shared::json(request, NAME, &[&api.token]).await?
    };
    drop_pasted(state).await;
    state["key"] = Value::Null;
    if screen.is_object() {
        let index = screen["index"].as_u64().unwrap_or(u64::MAX) as usize;
        if let Some(post) = state["posts"].as_array_mut().and_then(|posts| posts.get_mut(index)).filter(|_| editing) {
            *post = slim(&answer, &api.id);
        }
        state["screen"] = Value::Null;
        let view = posts_view(api, command, payload, state).await?;
        return Ok(shared::with_toast(view, if editing { "Post saved" } else { "Reply published" }));
    }
    let mut view = View::default();
    let post = slim(&answer, &api.id);
    let title = if when.is_some() { "Scheduled" } else { "Published" };
    if when.is_none() && !ui::text(&post, "url").is_empty() {
        view.action("Open in Browser", "open", post["url"].clone());
        view.action("Copy Link", "copy", post["url"].clone());
    }
    view.action("Write Another", "again", Value::Null);
    let planned = when.map(|at| format!("Goes out on {}.\n\n", shared::time_text(&json!(at)))).unwrap_or_default();
    let root = shared::detail(&format!("# {title}\n\n{planned}{}", shared::preview(&text)), vec![]);
    Ok(view.finish(state, title, root))
}

async fn paste(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let nothing = "Copy an image first. Files go into the Attachments field.";
    let reply = ctx.host("host.clipboard.read", json!({"format": "image"})).await.map_err(|_| nothing)?;
    let bytes = STANDARD.decode(ui::text(&reply, "data")).ok().filter(|b| !b.is_empty()).ok_or(nothing)?;
    let folder = ctx.paths.data_dir.join("clipboard-images");
    let file = folder.join(format!("{}.png", shared::uuid()?));
    let saved = async {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(&file, bytes).await
    };
    saved.await.map_err(|_| "The image could not be saved")?;
    let mut all = shared::rows(state, "pasted").to_vec();
    all.push(json!(file.to_string_lossy()));
    state["pasted"] = json!(all);
    Ok(())
}

/// Removes the copies of clipboard images. Files the user chose are never touched.
async fn drop_pasted(state: &mut Value) {
    for file in shared::rows(state, "pasted").iter().filter_map(Value::as_str) {
        let _ = tokio::fs::remove_file(file).await;
    }
    state["pasted"] = Value::Null;
}

// ---------------------------------------------------------------- notifications

const KINDS: [(&str, &str); 11] = [
    ("mention", "Mentions"),
    ("reblog", "Boosts"),
    ("favourite", "Favourites"),
    ("follow", "New followers"),
    ("follow_request", "Follow requests"),
    ("status", "New posts"),
    ("poll", "Finished polls"),
    ("update", "Edited posts"),
    ("admin.sign_up", "Sign-ups"),
    ("admin.report", "Reports"),
    ("severed_relationships", "Lost connections"),
];

/// The menu needs an account; the sign-in happens in a window.
pub async fn ready(ctx: &ExtensionContext, prefs: &Value) -> Result<(), String> {
    match Api::load(ctx, &instance(prefs)?).await? {
        Some(_) => Ok(()),
        None => Err("Sign in to Mastodon first: run View Home Timeline".into()),
    }
}

pub async fn menu(ctx: &ExtensionContext, prefs: &Value) -> Menu {
    let host = instance(prefs).unwrap_or_default();
    let answer = match Api::load(ctx, &host).await {
        Ok(Some(api)) => api.get("/api/v1/notifications?limit=80").await.map_err(|failure| match failure.status {
            401 | 403 => "Sign in again with View Home Timeline".into(),
            _ => failure.text,
        }),
        Ok(None) => Err("Sign in with View Home Timeline".into()),
        Err(text) => Err(text),
    };
    fill(&host, answer)
}

fn fill(host: &str, answer: Result<Value, String>) -> Menu {
    let page = json!(format!("https://{host}/notifications"));
    let mut menu;
    match answer {
        Err(text) => {
            menu = Menu::new("", NAME);
            menu.text(&text);
        }
        Ok(answer) => {
            let all = answer.as_array().map_or(&[][..], Vec::as_slice);
            let count = if all.len() >= 80 { "80+".to_owned() } else { all.len().to_string() };
            menu = Menu::new(if all.is_empty() { "" } else { &count }, &format!("Mastodon: {count} notifications"));
            if all.is_empty() {
                menu.text("No notifications");
            }
            let mut known = 0;
            for (kind, title) in KINDS {
                let count = all.iter().filter(|n| n["type"] == kind).count();
                known += count;
                if count > 0 {
                    menu.item(&format!("{title}: {count}"), "open", page.clone());
                }
            }
            if all.len() > known {
                menu.item(&format!("Other: {}", all.len() - known), "open", page.clone());
            }
            if !all.is_empty() {
                menu.separator();
                menu.item("Clear All Notifications", "dismiss", Value::Null);
            }
        }
    }
    menu.separator();
    menu.item("Open Notifications", "open", page);
    menu.item("Open Mastodon", "open", json!(format!("https://{host}")));
    menu
}

pub async fn dismiss(ctx: &ExtensionContext, prefs: &Value) -> Result<(), String> {
    let api = Api::load(ctx, &instance(prefs)?).await?.ok_or("Sign in to Mastodon first")?;
    let detail = "They disappear on every device. This cannot be undone.";
    if shared::confirm(ctx, "Clear all Mastodon notifications?", detail, "Clear All").await {
        api.send(Method::POST, "/api/v1/notifications/clear", None).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- command

async fn render(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let host = match instance(&payload["preferences"]) {
        Ok(host) => host,
        Err(text) => return Ok(shared::setup(state, NAME, &text, "")),
    };
    let Some(api) = Api::load(ctx, &host).await? else { return Ok(sign_in_view(state, &host)) };
    if command.starts_with("post-") || state["screen"].is_object() {
        return post_form(&api, command, payload, state);
    }
    match posts_view(&api, command, payload, state).await {
        Ok(view) => Ok(view),
        Err(failure) if failure.status == 401 => {
            // The user or the server withdrew the access.
            remember(ctx, &host, |entry| *entry = json!({})).await?;
            state["signing"] = json!(false);
            Ok(sign_in_view(state, &host))
        }
        Err(failure) => Ok(shared::failed(state, NAME, &failure.text, false)),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => {
            drop_pasted(state).await;
            return Ok(sdk::unchanged());
        }
        RUN => *state = json!({}),
        ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                return act(ctx, command, &verb, &data, payload, state).await;
            }
        }
        _ => {}
    }
    render(ctx, command, payload, state).await
}

async fn act(ctx: &ExtensionContext, command: &str, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let host = instance(&payload["preferences"])?;
    match verb {
        "authorize" => {
            authorize(ctx, &host).await?;
            state["signing"] = json!(true);
            return render(ctx, command, payload, state).await;
        }
        "sign-in" => {
            let name = sign_in(ctx, &host, &shared::typed(payload, "code")).await?;
            let view = render(ctx, command, payload, state).await?;
            return Ok(shared::with_toast(view, &format!("Signed in as {}", shared::line_or(&name, 60, "you"))));
        }
        "refresh" => state["posts"] = Value::Null,
        "back" => state["screen"] = Value::Null,
        "paste" => paste(ctx, state).await?,
        "unpaste" => drop_pasted(state).await,
        _ => {}
    }
    let Some(api) = Api::load(ctx, &host).await? else { return render(ctx, command, payload, state).await };
    let index = data["index"].as_u64().or(data.as_u64()).unwrap_or(u64::MAX) as usize;
    let post = state["posts"][index].clone();
    let path = format!("/api/v1/statuses/{}", sdk::encode_component(&shared::plain(&post["id"])));
    match verb {
        "publish" => return publish(ctx, &api, command, payload, state).await,
        "sign-out" => {
            if !shared::confirm(ctx, "Sign out of Mastodon?", &api.who(), "Sign Out").await {
                return Ok(sdk::unchanged());
            }
            sign_out(ctx, &api).await?;
            drop_pasted(state).await;
            *state = json!({});
        }
        "reply" if post.is_object() => {
            // A reply starts with the people it goes to and is never more public than the post.
            let who = format!("@{}", ui::text(&post, "acct"));
            let text = if post["own"] == true { String::new() } else { format!("{who} ") };
            state["key"] = Value::Null;
            state["screen"] = json!({"kind": "reply", "id": post["id"], "who": who, "text": text, "spoiler": post["spoiler"], "visibility": post["visibility"]});
        }
        "edit" if post.is_object() => {
            let (now, source) = (api.get(&path).await?, api.get(&format!("{path}/source")).await?);
            let media: Vec<&Value> = shared::rows(&now, "media_attachments").iter().map(|m| &m["id"]).collect();
            state["screen"] = json!({
                "kind": "edit", "id": post["id"], "index": index, "text": source["text"], "spoiler": source["spoiler_text"],
                "sensitive": now["sensitive"], "media": media,
            });
        }
        "toggle" if post.is_object() => {
            let act = ui::text(data, "do");
            if act == "reblog" && !shared::confirm(ctx, "Boost this post?", &shared::clip(&headline(&post), 120), "Boost").await {
                return Ok(sdk::unchanged());
            }
            let answer = api.send(Method::POST, &format!("{path}/{act}"), None).await?;
            let mut fresh = slim(&answer, &api.id);
            fresh["by"] = post["by"].clone();
            state["posts"][index] = fresh;
        }
        "delete" if post.is_object() => {
            if !shared::confirm(ctx, "Delete this post?", &shared::clip(&headline(&post), 120), "Delete Post").await {
                return Ok(sdk::unchanged());
            }
            api.send(Method::DELETE, &path, None).await?;
            if let Some(posts) = state["posts"].as_array_mut().filter(|posts| index < posts.len()) {
                posts.remove(index);
            }
            let view = render(ctx, command, payload, state).await?;
            return Ok(shared::with_toast(view, "Post deleted"));
        }
        _ => {}
    }
    render(ctx, command, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_read_from_many_spellings() {
        let host = |raw: &str| instance(&json!({"instance": raw}));
        for raw in ["mastodon.social", " https://mastodon.social/ ", "http://mastodon.social/@anna", "@anna@mastodon.social"] {
            assert_eq!(host(raw).unwrap(), "mastodon.social", "{raw}");
        }
        assert_eq!(host("social.example:8443").unwrap(), "social.example:8443");
        for bad in ["", "mastodon", "two words", "https://", "🎉"] {
            assert!(host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_boost_shows_the_post_inside_it() {
        let inner = json!({"id": "2", "content": "<p>Привет &amp; <b>x</b></p>", "account": {"id": "7", "acct": "anna", "display_name": ""},
            "url": "javascript:1", "uri": "https://a.example/2", "media_attachments": [{"type": "image", "preview_url": "https://a.example/p(1).png", "description": "[кот]"}]});
        let post = slim(&json!({"id": "1", "account": {"display_name": "Boris 🎉", "id": "8"}, "reblog": inner}), "7");
        assert_eq!((&post["id"], &post["by"], &post["own"]), (&json!("2"), &json!("Boris 🎉"), &json!(true)));
        assert_eq!((&post["text"], &post["url"], &post["name"]), (&json!("Привет & x"), &json!("https://a.example/2"), &json!("anna")));
        let shown = markdown(&post);
        assert!(shown.contains("![\\[кот\\]](https://a.example/p%281%29.png)"), "{shown}");
        let mut hidden = post;
        hidden["sensitive"] = json!(true);
        assert!(!markdown(&hidden).contains("p%281%29"));
        assert_eq!(headline(&slim(&json!({}), "")), "Empty post");
    }

    #[test]
    fn plans_need_five_minutes() {
        let now = shared::typed_moment("2026-03-05 12:00").unwrap();
        assert_eq!(plan(" ", now), Ok(None));
        assert!(plan("2026-03-05 12:06", now).unwrap().is_some());
        for bad in ["2026-03-05 12:04", "2026-03-04", "завтра"] {
            assert!(plan(bad, now).is_err(), "{bad}");
        }
    }

    #[test]
    fn notifications_are_counted_by_kind() {
        let menu = fill("m.example", Ok(json!([{"type": "mention"}, {"type": "mention"}, {"type": "quote"}])));
        let titles: Vec<&str> = menu.items.iter().map(|i| ui::text(i, "title")).filter(|t| !t.is_empty()).collect();
        assert_eq!(titles, ["Mentions: 2", "Other: 1", "Clear All Notifications", "Open Notifications", "Open Mastodon"]);
        assert_eq!(menu.title, "3");
        assert_eq!(fill("m.example", Err("Offline".into())).items[0]["title"], "Offline");
        assert_eq!(fill("m.example", Ok(json!({}))).items[0]["title"], "No notifications");
    }

    #[test]
    fn limits_stay_in_range() {
        for (raw, want) in [("", 20), ("5", 5), ("400", 40), ("0", 1), ("x", 20)] {
            assert_eq!(limit(&json!({"preferences": {"statusLimit": raw}}), "statusLimit"), want);
        }
    }
}
