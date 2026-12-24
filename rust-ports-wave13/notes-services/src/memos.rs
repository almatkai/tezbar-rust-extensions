//! Memos: a self-hosted server, version 0.22 or newer.
use crate::shared::{self as s, Failure, Fields};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{Body, Request},
};

const NAME: &str = "Memos";
const PAGE: usize = 20;
const MOST: usize = 500;
/// The default upload limit of a Memos server is 32 MB.
const FILE_LIMIT: u64 = 32 * 1024 * 1024;
/// Pictures travel inside the view, which may hold 2 MB.
const PICTURE_ROOM: usize = 1_300_000;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == s::DISPOSE {
        return Ok(sdk::unchanged());
    }
    let server = match server(payload, command != "openMemoWebsite") {
        Ok(server) => server,
        Err(text) => {
            if let (s::ACTION, Some((verb, data))) = (op, ui::route(state, payload)) {
                if let Some(done) = s::common(ctx, &verb, &data).await {
                    return done;
                }
            }
            if op == s::RUN && command == "sendMemo" {
                state["form"] = json!({"values": {"content": payload["argumentValues"]["text"]}});
                s::keep_form(ctx, state, command, &text.as_str().into()).await;
            }
            return Ok(s::setup(state, NAME, &text));
        }
    };
    let app = App { ctx, command, base: server.0, token: server.1 };
    match op {
        s::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(app.render(state));
            };
            app.act(&verb, &data, payload, state).await
        }
        s::SEARCH => {
            state["query"] = json!(ui::text(payload, "searchText").trim().to_lowercase());
            Ok(app.render(state))
        }
        s::MORE => {
            app.load_page(state).await;
            Ok(app.render(state))
        }
        s::RUN => app.start(payload, state).await,
        _ => app.reload(state).await,
    }
}

fn server(payload: &Value, needs_token: bool) -> Result<(String, String), String> {
    let host = ui::text(&payload["preferences"], "host");
    if host.trim().is_empty() {
        return Err("Add the address of your Memos server in the extension settings.".into());
    }
    let base = s::base_address(host)?;
    let token = if needs_token { s::credential(payload, "token", "Memos access token")? } else { String::new() };
    Ok((base, token))
}

struct App<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    base: String,
    token: String,
}

impl App<'_> {
    fn request(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}/{path}", self.base)).allow_http().bearer(&self.token)
    }

    async fn send(&self, method: Method, path: &str, body: Value) -> Result<Value, Failure> {
        let mut request = self.request(method, path);
        if !body.is_null() {
            request.body = Body::Json(body);
        }
        s::json(request, NAME, &[&self.token]).await
    }

    async fn start(&self, payload: &Value, state: &mut Value) -> CoreResult {
        *state = json!({"filter": "NORMAL", "query": ""});
        match self.command {
            "openMemoWebsite" => return s::common(self.ctx, "open", &json!(self.base)).await.unwrap_or_else(|| Ok(sdk::unchanged())),
            "sendMemo" => {
                s::begin_form(self.ctx, state, self.command, json!({"visibility": "PRIVATE"})).await;
                let given = ui::text(&payload["argumentValues"], "text");
                if !given.trim().is_empty() && s::join_draft(state, "content", given) {
                    self.save(state).await;
                    if state["screen"] == "saved" {
                        return Ok(sdk::no_view("Memo sent"));
                    }
                }
            }
            "sendMemoForm" => {
                s::begin_form(self.ctx, state, self.command, json!({"visibility": "PRIVATE"})).await;
                state["tags"] = json!(self.recent_tags().await);
            }
            _ => return self.reload(state).await,
        }
        Ok(self.render(state))
    }

    // ------------------------------------------------------------ list

    /// `users/1`, which the list needs to leave out other people's memos.
    async fn me(&self) -> Result<String, Failure> {
        let reply = match self.send(Method::GET, "api/v1/auth/me", Value::Null).await {
            Err(failure) if failure.status == 404 => {
                self.send(Method::GET, "api/v1/auth/sessions/current", Value::Null).await?
            }
            other => other?,
        };
        let name = reply["user"]["name"].as_str().or_else(|| reply["name"].as_str()).unwrap_or_default();
        if !resource(name, "users") {
            return Err("Memos did not say which user the token belongs to. The server may be too old; version 0.22 or newer is needed.".into());
        }
        Ok(name.to_owned())
    }

    async fn page(&self, user: &str, state: &str, size: usize, token: &str) -> Result<Value, Failure> {
        let mut path = format!("api/v1/memos?pageSize={size}&state={state}&parent={}", sdk::encode_component(user));
        if !token.is_empty() {
            path.push_str(&format!("&pageToken={}", sdk::encode_component(token)));
        }
        self.send(Method::GET, &path, Value::Null).await
    }

    async fn reload(&self, state: &mut Value) -> CoreResult {
        if self.command == "memosList" {
            state["memos"] = json!([]);
            state["next"] = json!("");
            state["error"] = Value::Null;
            state["screen"] = Value::Null;
            match self.me().await {
                Ok(user) => {
                    state["user"] = json!(user);
                    self.load_page(state).await;
                }
                Err(failure) => state["error"] = json!(failure.text),
            }
        }
        Ok(self.render(state))
    }

    async fn load_page(&self, state: &mut Value) {
        let (user, filter, next) = (ui::text(state, "user"), ui::text(state, "filter"), ui::text(state, "next"));
        let have = s::rows(state, "memos").len();
        if user.is_empty() || (have > 0 && next.is_empty()) || have >= MOST {
            return;
        }
        match self.page(user, filter, PAGE, next).await {
            Ok(reply) => {
                state["next"] = reply["nextPageToken"].as_str().map_or(json!(""), |t| json!(t));
                state["moreError"] = Value::Null;
                for memo in s::rows(&reply, "memos").iter().filter_map(slim) {
                    let known = s::rows(state, "memos").iter().any(|m| m["name"] == memo["name"]);
                    if let (false, Some(list)) = (known, state["memos"].as_array_mut()) {
                        list.push(memo);
                    }
                }
            }
            Err(failure) if have == 0 => state["error"] = json!(failure.text),
            Err(failure) => state["moreError"] = json!(failure.text),
        }
    }

    /// Tags of the latest memos, for the form. The form works without them.
    async fn recent_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = vec![];
        let Ok(user) = self.me().await else { return tags };
        let Ok(reply) = self.page(&user, "NORMAL", 50, "").await else { return tags };
        for memo in s::rows(&reply, "memos").iter().filter_map(slim) {
            for tag in s::picked(&memo, "tags") {
                if !tags.contains(&tag) && tags.len() < 100 {
                    tags.push(tag);
                }
            }
        }
        tags
    }

    // ------------------------------------------------------------ actions

    async fn act(&self, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
        if let Some(done) = s::common(self.ctx, verb, data).await {
            return done;
        }
        let name = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "save" => {
                s::take_values(state, payload);
                self.save(state).await;
            }
            "attach" => self.attach(state).await,
            "discard" | "again" => {
                s::clear_form(self.ctx, state, self.command).await;
                return self.start(&json!({}), state).await;
            }
            "filter" => {
                let archived = payload["formValues"]["value"] == "ARCHIVED";
                state["filter"] = json!(if archived { "ARCHIVED" } else { "NORMAL" });
                return self.reload(state).await;
            }
            "text" => {
                let text = find(state, &name).map(|m| m["content"].clone()).unwrap_or_default();
                return s::common(self.ctx, "copy", &text).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            "view" => {
                state["screen"] = json!("memo");
                state["memo"] = json!(name);
                state["pictures"] = json!(self.pictures(state, &name).await);
            }
            "back" => state["screen"] = Value::Null,
            "more" => self.load_page(state).await,
            "archive" | "restore" | "delete" => {
                if let Some(text) = self.change(verb, &name, state).await {
                    let mut reply = self.render(state);
                    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": text}]);
                    return Ok(reply);
                }
            }
            _ => return self.reload(state).await,
        }
        Ok(self.render(state))
    }

    /// Archives, restores or deletes. The answer is what to tell the user.
    async fn change(&self, verb: &str, name: &str, state: &mut Value) -> Option<String> {
        let path = format!("api/v1/{name}");
        let result = if verb == "delete" {
            let title = find(state, name).map(|m| s::first_line(ui::text(m, "content"), 80)).unwrap_or_default();
            let detail = format!("\"{title}\" is removed from the server for good.");
            if !s::confirm(self.ctx, "Delete this memo?", &detail, "Delete Memo").await {
                return None;
            }
            s::call(self.request(Method::DELETE, &path), NAME, &[&self.token]).await.map(|_| "Memo deleted")
        } else {
            let (target, done) = if verb == "archive" { ("ARCHIVED", "Memo archived") } else { ("NORMAL", "Memo restored") };
            self.send(Method::PATCH, &path, json!({"state": target})).await.map(|_| done)
        };
        Some(match result {
            Ok(done) => {
                if let Some(list) = state["memos"].as_array_mut() {
                    list.retain(|m| m["name"] != name);
                }
                state["screen"] = Value::Null;
                done.to_owned()
            }
            Err(failure) => format!("Nothing was changed. {}", failure.text),
        })
    }

    async fn save(&self, state: &mut Value) {
        let values = state["form"]["values"].clone();
        let text = s::text_of(&values, "content");
        let files: Vec<PathBuf> = s::picked(&values, "files").into_iter().map(PathBuf::from).collect();
        if text.is_empty() {
            return s::form_error(state, "content", "Enter some text");
        }
        let visibility = match ui::text(&values, "visibility") {
            shown @ ("PROTECTED" | "PUBLIC") => shown,
            _ => "PRIVATE",
        };
        if !s::may_send(self.ctx, state).await {
            return;
        }
        if visibility == "PUBLIC"
            && !s::confirm(self.ctx, "Publish this memo?", "Everyone who can open your Memos server can read it.", "Publish").await
        {
            return;
        }
        // Files go first: if one of them fails, no memo exists yet and nothing is doubled.
        let mut attached = vec![];
        for file in &files {
            match self.upload(file, state).await {
                Ok(attachment) => attached.push(attachment),
                Err(mut failure) => {
                    failure.unsure = false;
                    return s::keep_form(self.ctx, state, self.command, &failure).await;
                }
            }
        }
        let mut content = text;
        for tag in s::picked(&values, "tags") {
            content.push_str(&format!(" #{tag}"));
        }
        let body = json!({"content": content, "visibility": visibility});
        match self.send(Method::POST, "api/v1/memos", body).await {
            Ok(memo) => {
                s::clear_form(self.ctx, state, self.command).await;
                let name = ui::text(&memo, "name");
                state["screen"] = json!("saved");
                state["saved"] = json!({"name": if resource(name, "memos") { name } else { "" }, "content": content, "files": attached});
                if !attached.is_empty() {
                    self.attach(state).await;
                }
            }
            Err(failure) => s::keep_form(self.ctx, state, self.command, &failure).await,
        }
    }

    /// Links the uploaded files to the memo that was just created.
    async fn attach(&self, state: &mut Value) {
        let name = ui::text(&state["saved"], "name").to_owned();
        let result = if name.is_empty() {
            Err(Failure::from("The server did not return the new memo's name."))
        } else {
            let body = json!({"attachments": state["saved"]["files"]});
            s::call(self.request(Method::PATCH, &format!("api/v1/{name}/attachments")).body(Body::Json(body)), NAME, &[&self.token])
                .await
                .map(|_| ())
        };
        state["saved"]["warning"] = match result {
            Ok(()) => Value::Null,
            Err(failure) => json!(format!("The memo is saved, but its files are not attached. {}", failure.text)),
        };
    }

    async fn upload(&self, path: &Path, state: &mut Value) -> Result<Value, Failure> {
        let name = ui::clean_line(&path.file_name().unwrap_or_default().to_string_lossy(), 255);
        let (owned, shown) = (path.to_owned(), s::clip(&name, 80));
        let read = tokio::task::spawn_blocking(move || {
            let info = std::fs::metadata(&owned).map_err(|_| "could not be read")?;
            if !info.is_file() {
                return Err("is not a file");
            }
            if info.len() > FILE_LIMIT {
                return Err("is larger than 32 MB");
            }
            let changed = info.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
            let bytes = std::fs::read(&owned).map_err(|_| "could not be read")?;
            Ok((format!("{}-{}", changed.as_nanos(), bytes.len()), bytes))
        })
        .await
        .unwrap_or(Err("could not be read"));
        let (stamp, bytes) = read.map_err(|reason| Failure::from(format!("\"{shown}\" {reason}.")))?;
        // A file that already arrived during an earlier try is not sent again.
        let key = format!("{}|{stamp}", path.to_string_lossy());
        if state["uploaded"][&key].is_object() {
            return Ok(state["uploaded"][&key].clone());
        }
        let body = json!({"filename": name, "type": mime(&name), "content": STANDARD.encode(bytes)});
        let request = self.request(Method::POST, "api/v1/attachments").body(Body::Json(body)).timeout(50);
        let reply = s::json(request, NAME, &[&self.token]).await.map_err(|mut failure| {
            failure.text = format!("\"{shown}\" was not uploaded. {}", failure.text);
            failure
        })?;
        if !resource(ui::text(&reply, "name"), "attachments") {
            return Err(format!("\"{shown}\" was not uploaded. Memos sent an answer without a file name.").into());
        }
        let attachment = json!({"name": reply["name"], "filename": name, "type": mime(&name)});
        state["uploaded"][&key] = attachment.clone();
        Ok(attachment)
    }

    /// Pictures of a memo as data addresses, as many as fit.
    async fn pictures(&self, state: &Value, name: &str) -> Vec<Value> {
        let mut found = vec![];
        let mut room = PICTURE_ROOM;
        let files = find(state, name).map(|m| s::rows(m, "files").to_vec()).unwrap_or_default();
        for file in files.iter().filter(|f| ui::text(f, "type").starts_with("image/")).take(6) {
            let (id, title) = (ui::text(file, "name"), ui::text(file, "filename"));
            if !resource(id, "attachments") && !resource(id, "resources") {
                continue;
            }
            let request = self
                .request(Method::GET, &format!("file/{id}/{}?thumbnail=1", sdk::encode_component(title)))
                .header("Cookie", format!("memos.access-token={}", self.token))
                .limit(room * 3 / 4);
            let picture = s::call(request, NAME, &[&self.token]).await.ok().and_then(|r| s::picture(&r.body));
            if let Some(data) = picture.filter(|p| p.len() < room) {
                room -= data.len();
                found.push(json!({"title": title, "data": data}));
            }
        }
        found
    }

    // ------------------------------------------------------------ views

    fn render(&self, state: &mut Value) -> Value {
        match ui::text(state, "screen") {
            "saved" => return self.saved_view(state),
            "memo" => return self.memo_view(state),
            _ => {}
        }
        if self.command == "memosList" {
            return self.list_view(state);
        }
        let mut fields = Fields::new(state);
        fields.area("content", "Memo", "Markdown is allowed").required();
        if self.command == "sendMemoForm" {
            fields.files("files", "Files");
            let mut tags = s::picked(state, "tags");
            tags.extend(s::picked(&state["form"]["values"], "tags").into_iter().filter(|t| !tags.contains(t)).collect::<Vec<_>>());
            if !tags.is_empty() {
                fields.picks("tags", "Tags", &tags);
            }
        }
        let levels = [("PRIVATE", "Only me"), ("PROTECTED", "Signed-in users"), ("PUBLIC", "Everyone")];
        fields.choice("visibility", "Who can read it", &levels.map(|(v, t)| (v.to_owned(), t.to_owned())));
        let mut view = View::default();
        view.submit("Send Memo", "save", Value::Null);
        s::form_view(view, state, "Send Memo", fields, false)
    }

    fn saved_view(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let saved = state["saved"].clone();
        let name = ui::text(&saved, "name");
        let mut markdown = "# Memo sent\n\n".to_owned();
        if let Some(warning) = saved["warning"].as_str() {
            markdown.push_str(&format!("**{}**\n\n", ui::escape_markdown(warning)));
            if !name.is_empty() {
                view.action("Attach Files Again", "attach", Value::Null);
            }
        }
        markdown.push_str(&format!("---\n\n{}", s::note_markdown(ui::text(&saved, "content"))));
        let link = if name.is_empty() { self.base.clone() } else { format!("{}/{name}", self.base) };
        view.link_actions("Open in Browser", "Copy Link", &link);
        view.action("Write Another", "again", Value::Null);
        let root = s::detail(&mut view, markdown, vec![], false);
        view.finish(state, NAME, root)
    }

    fn actions(&self, view: &mut View, memo: &Value, listed: bool) -> Vec<String> {
        let name = ui::text(memo, "name");
        let mut ids = vec![];
        if listed {
            ids.push(view.action("View Memo", "view", name));
        }
        ids.push(view.action("Open in Browser", "open", format!("{}/{name}", self.base)));
        ids.push(view.action("Copy Text", "text", name));
        if memo["state"] == "ARCHIVED" {
            ids.push(view.action("Restore Memo", "restore", name));
            ids.push(view.action("Delete Memo", "delete", name));
        } else {
            ids.push(view.action("Archive Memo", "archive", name));
        }
        ids
    }

    fn memo_view(&self, state: &mut Value) -> Value {
        let Some(memo) = find(state, ui::text(state, "memo")).cloned() else {
            state["screen"] = Value::Null;
            return self.list_view(state);
        };
        let mut view = View::default();
        self.actions(&mut view, &memo, false);
        let mut markdown = s::note_markdown(ui::text(&memo, "content"));
        for picture in s::rows(state, "pictures") {
            markdown.push_str(&format!("\n\n![{}]({})", ui::escape_markdown(ui::text(picture, "title")), ui::text(picture, "data")));
        }
        let root = s::detail(&mut view, markdown, facts("Detail", &memo), true);
        view.finish(state, NAME, root)
    }

    fn list_view(&self, state: &mut Value) -> Value {
        if let Some(text) = state["error"].as_str().map(str::to_owned) {
            return s::failed(state, NAME, &text, false);
        }
        let mut view = View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let query = ui::text(state, "query").to_owned();
        let memos = s::rows(state, "memos");
        let has_more = !ui::text(state, "next").is_empty() && memos.len() < MOST;
        let shown: Vec<&Value> = memos.iter().filter(|m| query.is_empty() || ui::text(m, "content").to_lowercase().contains(&query)).collect();
        let room = (900_000 / shown.len().max(1)).min(8000);
        let mut rows = vec![];
        for memo in &shown {
            let content = ui::text(memo, "content");
            let mut ids = self.actions(&mut view, memo, true);
            ids.push(refresh.clone());
            let title = Some(s::first_line(content, 120)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Memo without text".into());
            let day = s::local_day(ui::text(memo, "created"));
            let mut row = ui::list_item(ui::text(memo, "name"), &title, if memo["pinned"] == true { "Pinned" } else { "" }, Some(&day), ids);
            let mut text = ui::bounded(content, room);
            if text.len() < content.len() {
                text.push('…');
            }
            s::pane(&mut row, s::note_markdown(&text), facts("List.Item.Detail", memo));
            rows.push(row);
        }
        let found = !rows.is_empty();
        if let Some(text) = state["moreError"].as_str() {
            let more = view.action("Load More", "more", Value::Null);
            let mut row = ui::list_item("more-error", "Older memos did not load", "", None, vec![more]);
            s::pane(&mut row, ui::escape_markdown(text), vec![]);
            rows.push(row);
        } else if !found {
            let (title, text) = match (query.is_empty(), has_more) {
                (true, _) => ("No memos here", "Memos you write appear in this list."),
                (_, true) => ("Nothing found yet", "Only the loaded memos were searched. Load more to look further back."),
                _ => ("Nothing found", "Try another word."),
            };
            let mut ids = vec![refresh];
            if has_more {
                ids.insert(0, view.action("Load More", "more", Value::Null));
            }
            rows.push(ui::empty("List.EmptyView", title, text, &ids));
        }
        let filters = [("NORMAL", "Active"), ("ARCHIVED", "Archived")];
        let accessory = view.dropdown("Which memos", ui::text(state, "filter"), "filter", filters.into_iter());
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": found || state["moreError"].is_string(),
            "searchBarPlaceholder": "Search loaded memos", "searchBarAccessory": accessory,
            "pagination": {"hasMore": has_more, "pageSize": PAGE},
        });
        view.finish(state, NAME, s::list(props, rows))
    }
}

fn facts(prefix: &str, memo: &Value) -> Vec<Value> {
    let who = match ui::text(memo, "visibility") {
        "PRIVATE" => "Only me",
        "PROTECTED" => "Signed-in users",
        "PUBLIC" => "Everyone",
        _ => "",
    };
    let files: Vec<&str> = s::rows(memo, "files").iter().map(|f| ui::text(f, "filename")).collect();
    [
        s::label(prefix, "Readable by", who),
        s::label(prefix, "Created", &s::local_time(ui::text(memo, "created"))),
        s::label(prefix, "Changed", &s::local_time(ui::text(memo, "updated"))),
        s::tag_row(prefix, "Tags", &s::picked(memo, "tags")),
        s::label(prefix, "Files", &s::clip(&files.join(", "), 500)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn find<'a>(state: &'a Value, name: &str) -> Option<&'a Value> {
    s::rows(state, "memos").iter().find(|m| m["name"] == name)
}

/// `kind/id` with an id that is safe inside a path.
fn resource(name: &str, kind: &str) -> bool {
    name.strip_prefix(kind).and_then(|rest| rest.strip_prefix('/')).is_some_and(s::plain_id)
}

fn slim(memo: &Value) -> Option<Value> {
    let name = ui::text(memo, "name");
    if !resource(name, "memos") {
        return None;
    }
    let content = ui::text(memo, "content");
    let mut tags = s::picked(memo, "tags");
    if tags.is_empty() {
        tags = s::picked(&memo["property"], "tags");
    }
    let files = ["attachments", "resources"].iter().map(|key| s::rows(memo, key)).find(|list| !list.is_empty()).unwrap_or(&[]);
    let files: Vec<Value> = files
        .iter()
        .take(50)
        .map(|f| json!({"name": f["name"], "filename": ui::clean_line(ui::text(f, "filename"), 255), "type": f["type"]}))
        .collect();
    Some(json!({
        "name": name, "content": content, "visibility": memo["visibility"], "pinned": memo["pinned"],
        "state": memo["state"], "created": memo["createTime"], "updated": memo["updateTime"],
        "tags": tags.iter().map(|t| ui::clean_line(t, 100)).filter(|t| !t.is_empty()).collect::<Vec<_>>(), "files": files,
    }))
}

fn mime(name: &str) -> &'static str {
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ending.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_must_fit_a_path() {
        assert!(resource("memos/AbC-1_2", "memos"));
        for bad in ["memos/", "memos/../users/1", "users/1", "memos", "memosx/1", "memos/1?x=1"] {
            assert!(!resource(bad, "memos"), "{bad}");
        }
    }

    #[test]
    fn memos_of_old_and_new_servers() {
        let new = slim(&json!({"name": "memos/a", "content": "ю", "tags": ["x"], "attachments": [{"name": "attachments/1", "filename": "a.png", "type": "image/png"}]})).unwrap();
        assert_eq!(new["files"][0]["filename"], "a.png");
        let old = slim(&json!({"name": "memos/a", "property": {"tags": ["y"]}, "resources": [{"name": "resources/1"}]})).unwrap();
        assert_eq!((&old["tags"], &old["files"][0]["name"]), (&json!(["y"]), &json!("resources/1")));
        assert!(slim(&json!({"name": 5})).is_none());
    }

    #[test]
    fn file_kinds() {
        assert_eq!(mime("Фото.JPG"), "image/jpeg");
        assert_eq!(mime("archive"), "application/octet-stream");
        assert_eq!(mime(".🙂"), "application/octet-stream");
    }
}
