//! put.io: files, search, transfers and history of an account.
//!
//! Download and stream addresses contain the access token, because players and browsers have no
//! other way to sign in. They are made only when the user opens or copies one, and never shown.
use crate::shared;
use serde_json::{json, Value};
use shared::Step;
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};
use url::Url;

const API: &str = "https://api.put.io/v2";

struct Api(String);

impl Api {
    async fn send(&self, request: Request) -> Result<Value, String> {
        let reply = request.header("Authorization", format!("token {}", self.0)).header("Accept", "application/json").limit(32 * 1024 * 1024).timeout(30).send().await?;
        match reply.status {
            401 => return Err("You are not authorized. Check the put.io token in the settings.".into()),
            404 => return Err("Resource not found".into()),
            _ if reply.ok() => {}
            _ => {
                let said = reply.json().map(|body| shared::show(&body["error_message"])).unwrap_or_default().replace(&self.0, "…");
                let general = reply.success().err().unwrap_or_default();
                return Err(if said.is_empty() { general } else { format!("put.io says: {said}") });
            }
        }
        reply.json()
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        self.send(Request::get(format!("{API}{path}"))).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        self.send(Request::post(format!("{API}{path}"), body)).await
    }

    /// The settings of the account.
    async fn account(&self, fresh: bool) -> Result<Arc<Value>, String> {
        shared::cached(&shared::account_key(&self.0, "account"), fresh, async {
            Ok(self.get("/account/info").await?["info"]["settings"].clone())
        })
        .await
    }

    /// The content of a folder, with the folder itself as `parent`.
    async fn folder(&self, id: i64, fresh: bool) -> Result<Arc<Value>, String> {
        shared::cached(&shared::account_key(&self.0, &format!("folder {id}")), fresh, async {
            let first = self.get(&format!("/files/list?parent_id={id}&mp4_status=true")).await?;
            let mut files = shared::list(&first["files"]).to_vec();
            let mut next = first["cursor"].as_str().map(str::to_owned);
            for _ in 0..10 {
                let Some(cursor) = next.filter(|cursor| !cursor.is_empty()) else { break };
                let more = self.post("/files/list/continue", json!({"cursor": cursor})).await?;
                files.extend(shared::list(&more["files"]).iter().cloned());
                next = more["cursor"].as_str().map(str::to_owned);
            }
            Ok(json!({"parent": first["parent"], "files": files}))
        })
        .await
    }

    fn address(&self, file: i64, what: &str) -> String {
        let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("oauth_token", &self.0).finish();
        format!("{API}/files/{file}/{what}?{query}")
    }
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

fn is_folder(file: &Value) -> bool {
    file["file_type"] == "FOLDER"
}

/// The name of the stream of an audio or video file.
fn stream(file: &Value) -> Option<&'static str> {
    let kind = file["content_type"].as_str()?;
    if kind.starts_with("audio") || file["file_type"] == "AUDIO" {
        Some("stream.mp3")
    } else {
        kind.starts_with("video").then_some("stream")
    }
}

fn mp4(file: &Value) -> bool {
    stream(file) == Some("stream") && file["is_mp4_available"] == true
}

fn icon(file: &Value) -> &'static str {
    match ui::text(file, "file_type") {
        "FOLDER" => "Folder",
        "VIDEO" => "🎬",
        "AUDIO" => "🎵",
        "IMAGE" => "🖼",
        _ => "Document",
    }
}

fn root(command: &str, payload: &Value) -> Value {
    let argument = |name: &str| ui::bounded(ui::text(&payload["argumentValues"], name), 100_000);
    match command {
        "search-files" => json!({"s": "search", "q": argument("query").trim(), "remote": true}),
        "new-transfer" => json!({"s": "add", "links": argument("links").trim()}),
        "transfers" => json!({"s": "transfers", "q": ""}),
        "history" => json!({"s": "history", "q": ""}),
        _ => json!({"s": "folder", "id": 0, "name": "Your Files", "q": ""}),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let api = shared::key(payload, "token").map(Api);
    // The app asks for this every three seconds, and only the transfers have something new.
    if op == "extension:refresh-session" {
        let (Some(api), true) = (api, shared::top(state)["s"] == "transfers") else { return Ok(sdk::unchanged()) };
        return Ok(match api.get("/transfers/list").await {
            Ok(data) => draw_transfers(state, &data),
            Err(_) => sdk::unchanged(),
        });
    }
    let step = shared::step(ctx, op, payload, state, root(command, payload)).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let Some(api) = api else {
        return Ok(shared::setup(state, "put.io Is Not Set Up", "Get a token at put.io/raycast and enter it in the settings."));
    };
    match step {
        Step::Verb(verb, data) => act(ctx, &api, payload, state, (&verb, &data)).await,
        Step::Show { fresh } => draw(ctx, &api, state, fresh).await,
        Step::Done(reply) => Ok(reply),
    }
}

/// One link on each line.
fn links(typed: &str) -> Vec<Value> {
    typed.lines().map(str::trim).filter(|line| !line.is_empty()).map(|line| json!({"url": line})).collect()
}

async fn act(ctx: &ExtensionContext, api: &Api, payload: &Value, state: &mut Value, (verb, data): (&str, &Value)) -> CoreResult {
    let id = data["id"].as_i64().unwrap_or_default();
    match verb {
        "open-file" => ui::open_url(ctx, &api.address(id, "download")).await,
        "copy-file" => ui::copy_text(ctx, &api.address(id, ui::text(data, "what")), "Copied").await,
        "vlc" => shared::open_with(ctx, ui::text(data, "app"), &api.address(id, ui::text(data, "what"))).await,
        "rename" => {
            let name = shared::entered(payload, "name");
            if name.is_empty() {
                return Err("Enter a name".into());
            }
            api.post("/files/rename", json!({"file_id": id, "name": name})).await?;
            shared::forget();
            shared::pop(state);
            Ok(shared::say(draw(ctx, api, state, true).await?, "File renamed", true))
        }
        "delete" => {
            let name = shared::clip(ui::text(data, "name"), 120);
            // Asked again, because this decides whether the file can be brought back.
            let trash = api.account(true).await?["trash_enabled"] == true;
            let (title, detail, button) = if trash {
                (format!("Send {name} to the trash?"), "You can bring it back from the trash of put.io.", "Send to Trash")
            } else {
                (format!("Are you sure you want to delete {name}?"), "The trash of your put.io account is off, so this cannot be undone.", "Delete")
            };
            if !shared::confirm(ctx, &title, detail, button).await? {
                return Ok(sdk::unchanged());
            }
            let path = "/files/delete?skip_nonexistents=true&skip_owner_check=false&partial_delete=false";
            api.post(path, json!({"file_ids": id.to_string()})).await.map_err(|reason| format!("Failed to delete file: {reason}"))?;
            shared::forget();
            Ok(shared::say(draw(ctx, api, state, true).await?, if trash { "Sent to the trash" } else { "File deleted" }, true))
        }
        "add" => {
            let links = links(shared::typed(payload, "links"));
            if links.is_empty() {
                return Err("Enter at least one link".into());
            }
            let answer = api.post("/transfers/add-multi", json!({"urls": Value::Array(links).to_string()})).await?;
            let (added, errors) = (shared::list(&answer["transfers"]), shared::list(&answer["errors"]));
            let (screen, said) = match errors {
                [] => (json!({"s": "transfers", "q": ""}), "Transfers added"),
                [one] if added.is_empty() => return Err(format!("Failed to add transfer: {}", shared::show(&one["error_type"]))),
                _ if added.is_empty() => (json!({"s": "errors", "q": "", "errors": errors}), "Failed to add transfers"),
                _ => (json!({"s": "errors", "q": "", "errors": errors}), "Failed to add some transfers"),
            };
            let good = errors.is_empty();
            shared::push(state, screen);
            Ok(shared::say(draw(ctx, api, state, true).await?, said, good))
        }
        _ => draw(ctx, api, state, false).await,
    }
}

async fn draw(ctx: &ExtensionContext, api: &Api, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    // Every screen depends on the account, as in the original.
    let settings = match api.account(fresh).await {
        Ok(settings) => settings,
        Err(reason) => return Ok(shared::failed(state, "put.io", &reason)),
    };
    let id = screen["id"].as_i64().unwrap_or_default();
    let result = match ui::text(&screen, "s") {
        "add" => return Ok(draw_add(state, &screen)),
        "rename" => return Ok(draw_rename(state, &screen)),
        "errors" => return Ok(draw_errors(state, &screen)),
        "search" if ui::text(&screen, "q").trim().is_empty() => Ok(json!({"files": [], "total": 0})),
        "search" => search(api, ui::text(&screen, "q").trim(), fresh).await.map(|data| (*data).clone()),
        "transfers" => return Ok(match api.get("/transfers/list").await {
            Ok(data) => draw_transfers(state, &data),
            Err(reason) => shared::failed(state, "Transfers", &reason),
        }),
        "history" if settings["history_enabled"] != true => {
            let root = shared::detail("History is disabled in your put.io account settings.", vec![], &[]);
            return Ok(shared::finish(state, View::default(), "History", root));
        }
        "history" => return Ok(match api.get("/events/list").await {
            Ok(data) => draw_history(state, &data),
            Err(reason) => shared::failed(state, "History", &reason),
        }),
        "file" => api.folder(id, fresh).await.map(|data| json!({"files": [data["parent"]]})),
        _ => api.folder(id, fresh).await.map(|data| (*data).clone()),
    };
    let data = match result {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Files", &reason)),
    };
    let playable = shared::list(&data["files"]).iter().any(|file| stream(file).is_some());
    let vlc = if playable { shared::application(ctx, "org.videolan.vlc", &["VLC", "VLC media player"]).await } else { None };
    Ok(draw_files(state, &screen, &data, (vlc, settings["trash_enabled"] == true)))
}

async fn search(api: &Api, query: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let mut url = Url::parse(&format!("{API}/files/search")).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("query", query).append_pair("per_page", "50");
    shared::cached(&shared::account_key(&api.0, &format!("search {query}")), fresh, api.send(Request::get(url))).await
}

/// What can be done with a file or folder without changing it.
fn navigation(view: &mut View, file: &Value, vlc: Option<&str>) -> Vec<String> {
    let id = file["id"].as_i64().unwrap_or_default();
    let mut actions = vec![];
    if is_folder(file) {
        actions.push(view.action("Open", "push", json!({"s": "folder", "id": id, "name": shared::show(&file["name"]), "q": ""})));
    }
    let page = format!("https://put.io/files/{id}");
    actions.push(view.action("Open in Browser", "open", page.as_str()));
    actions.push(view.action("Download in Browser", "open-file", json!({"id": id})));
    actions.push(view.action("Copy URL", "copy", page));
    shared::shortcut(view, &["cmd", "shift"], "c");
    actions.push(view.action("Copy Download URL", "copy-file", json!({"id": id, "what": "download"})));
    shared::shortcut(view, &["cmd", "shift"], "d");
    let streams = [("Copy Stream URL", "Open in VLC", stream(file)), ("Copy MP4 Stream URL", "Open MP4 in VLC", mp4(file).then_some("mp4/stream"))];
    for (copy, _, what) in streams {
        actions.extend(what.map(|what| view.action(copy, "copy-file", json!({"id": id, "what": what}))));
    }
    for (_, play, what) in streams {
        actions.extend(what.zip(vlc).map(|(what, app)| view.action(play, "vlc", json!({"id": id, "what": what, "app": app}))));
    }
    actions
}

fn draw_files(state: &mut Value, screen: &Value, data: &Value, (vlc, trash): (Option<String>, bool)) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let searching = screen["s"] == "search";
    let mut rows = vec![];
    for file in shared::list(&data["files"]).iter().filter(|file| file["id"].is_i64()) {
        let (id, name) = (&file["id"], shared::show(&file["name"]));
        let mut actions = navigation(&mut view, file, vlc.as_deref());
        let shared_file = file["is_shared"] == true;
        if !shared_file {
            actions.push(view.action("Rename", "push", json!({"s": "rename", "id": id, "name": file["name"]})));
            shared::shortcut(&mut view, &["cmd"], "r");
            actions.push(view.action(if trash { "Send to Trash" } else { "Delete" }, "delete", json!({"id": id, "name": name})));
            shared::danger(&mut view);
        }
        actions.push(refresh.clone());
        let sender = if shared_file { shared::show(&file["sender_name"]) } else { String::new() };
        rows.push(shared::row(&id.to_string(), &name, "", icon(file), &[sender, shared::size(number(&file["size"]))], &actions));
    }
    let (title, hint) = match ui::text(screen, "s") {
        "search" if ui::text(screen, "q").trim().is_empty() => ("Search Files".to_owned(), "Type the name of a file."),
        "search" => ("No Results".to_owned(), ""),
        "file" => ("File".to_owned(), "put.io did not name the file."),
        _ => ("This folder is empty".to_owned(), ""),
    };
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", &title, hint, std::slice::from_ref(&refresh)));
    } else if searching {
        let mut found = ui::section("Results", rows);
        found["props"]["subtitle"] = json!(number(&data["total"]).to_string());
        rows = vec![found];
    }
    let name = shared::show(&screen["name"]);
    let (name, placeholder) = match ui::text(screen, "s") {
        "search" => ("Search Files".to_owned(), "Search in put.io".to_owned()),
        "file" => ("File".to_owned(), String::new()),
        _ => (name.clone(), format!("Search in {name}")),
    };
    shared::finish(state, view, &name, ui::node("List", json!({"searchBarPlaceholder": placeholder, "actionIds": [refresh]}), rows))
}

fn draw_transfers(state: &mut Value, data: &Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let now = chrono::Utc::now();
    let mut rows = vec![];
    for transfer in shared::list(&data["transfers"]) {
        let status = ui::text(transfer, "status");
        let ended = transfer["finished_at"].as_str().or(transfer["created_at"].as_str()).and_then(shared::moment);
        let (note, icon, color) = match status {
            "COMPLETED" => (format!("completed {}", shared::ago(ended, now)), "Checkmark", "green"),
            "ERROR" => ("error".into(), "XMark", "red"),
            _ => (shared::line(status).to_lowercase().replace('_', " "), "Download", "green"),
        };
        let done = number(&transfer["percent_done"]).min(100);
        let progress = if status == "COMPLETED" { String::new() } else { format!("{done}%") };
        let mut actions = vec![];
        if transfer["userfile_exists"] == true {
            actions.extend(transfer["file_id"].as_i64().filter(|id| *id > 0).map(|id| file_actions(&mut view, id)).unwrap_or_default());
        }
        actions.push(refresh.clone());
        let notes = [progress, note, shared::size(number(&transfer["size"]))];
        let mut row = shared::row(&format!("t{}", transfer["id"]), &shared::show(&transfer["name"]), &shared::show(&transfer["error_message"]), icon, &notes, &actions);
        shared::tint(&mut row, color);
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No transfers", "Add links with the New Transfer command.", std::slice::from_ref(&refresh)));
    }
    shared::finish(state, view, "Transfers", ui::node("List", json!({"searchBarPlaceholder": "Search in transfers", "actionIds": [refresh]}), rows))
}

/// The file of a transfer. What depends on its kind is on the screen behind "Show File", so that a
/// long list does not ask put.io about every file.
fn file_actions(view: &mut View, id: i64) -> Vec<String> {
    let mut actions = vec![view.action("Show File", "push", json!({"s": "file", "id": id, "q": ""}))];
    actions.extend(navigation(view, &json!({"id": id}), None));
    actions
}

fn draw_history(state: &mut Value, data: &Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let now = chrono::Utc::now();
    let mut rows = vec![];
    for event in shared::list(&data["events"]) {
        let when = shared::ago(event["created_at"].as_str().and_then(shared::moment), now);
        let id = format!("e{}", event["id"]);
        rows.push(match ui::text(event, "type") {
            "transfer_completed" => {
                let mut actions = event["file_id"].as_i64().filter(|id| *id > 0).map(|id| file_actions(&mut view, id)).unwrap_or_default();
                actions.push(refresh.clone());
                let notes = [when, shared::size(number(&event["transfer_size"]))];
                shared::row(&id, &shared::show(&event["transfer_name"]), "", "Download", &notes, &actions)
            }
            "file_shared" => {
                let notes = [when, shared::show(&event["sharing_user_name"])];
                shared::row(&id, &shared::show(&event["file_name"]), "", "Person", &notes, std::slice::from_ref(&refresh))
            }
            _ => continue,
        });
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No events", "", std::slice::from_ref(&refresh)));
    }
    shared::finish(state, view, "History", ui::node("List", json!({"searchBarPlaceholder": "Search in history", "actionIds": [refresh]}), rows))
}

fn draw_add(state: &mut Value, screen: &Value) -> Value {
    let mut view = View::default();
    let add = view.submit("Add Transfers", "add", Value::Null);
    let fields = vec![
        shared::required(shared::field("TextArea", "links", "Links", ui::text(screen, "links"), "magnet:?xt=urn:btih...")),
        shared::remark("", "Torrent links, magnet links, direct links or links to video pages. One on each line."),
    ];
    shared::finish(state, view, "New Transfer", shared::form(&[add], fields))
}

fn draw_rename(state: &mut Value, screen: &Value) -> Value {
    let mut view = View::default();
    let save = view.submit("Rename", "rename", json!({"id": screen["id"]}));
    let field = shared::required(shared::field("TextField", "name", "Name", ui::text(screen, "name"), ""));
    shared::finish(state, view, "Rename", shared::form(&[save], vec![field]))
}

fn draw_errors(state: &mut Value, screen: &Value) -> Value {
    let mut view = View::default();
    let transfers = view.action("View Transfers", "push", json!({"s": "transfers", "q": ""}));
    let errors = shared::list(&screen["errors"]).iter().enumerate();
    let row = |(index, error): (usize, &Value)| {
        let note = shared::show(&error["error_type"]);
        shared::row(&format!("x{index}"), &shared::show(&error["url"]), "", "Link", &[note], std::slice::from_ref(&transfers))
    };
    let rows = errors.map(row).collect();
    shared::finish(state, view, "Links That Failed", ui::node("List", json!({"actionIds": [transfers]}), rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_depend_on_the_kind_of_file() {
        let file = |kind: &str, content: Value, ready: bool| json!({"file_type": kind, "content_type": content, "is_mp4_available": ready});
        for (file, expected) in [
            (file("VIDEO", json!("video/x-matroska"), true), (Some("stream"), true)),
            (file("VIDEO", json!("video/mp4"), false), (Some("stream"), false)),
            (file("AUDIO", json!("application/ogg"), true), (Some("stream.mp3"), false)),
            (file("FOLDER", json!("application/x-directory"), true), (None, false)),
            (file("VIDEO", json!(null), true), (None, false)),
        ] {
            assert_eq!((stream(&file), mp4(&file)), expected, "{file}");
        }
    }

    #[test]
    fn tokens_cannot_change_an_address() {
        assert_eq!(Api("A&b=c#".into()).address(5, "mp4/stream"), "https://api.put.io/v2/files/5/mp4/stream?oauth_token=A%26b%3Dc%23");
    }

    #[test]
    fn each_line_is_a_link() {
        assert_eq!(links(" magnet:?a \r\n\n https://example.com/ф "), [json!({"url": "magnet:?a"}), json!({"url": "https://example.com/ф"})]);
        assert!(links(" \n ").is_empty());
    }
}
