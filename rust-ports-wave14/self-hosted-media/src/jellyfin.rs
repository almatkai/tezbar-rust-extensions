//! Jellyfin: movies, shows and collections, scheduled tasks and the devices in use.
//!
//! The key travels in a header only. Posters are fetched by the extension for the same reason.
use crate::kit::{self, text, After, App, Fault, Gallery, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const NAME: &str = "Jellyfin";
const PAGE: usize = 100;
/// The app draws posters in a small tile, and a hundred or more must fit into one view.
const POSTER: &str = "fillWidth=94&fillHeight=140&quality=60";
/// Sessions seen in the last 16 minutes count as recent.
const RECENT: i64 = 960;

struct Server {
    base: String,
    user: String,
    key: String,
}

struct Jellyfin {
    server: Result<Server, Fault>,
    command: String,
    columns: u64,
    watched: bool,
    favorite: bool,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let base = kit::base_address(text(&payload["preferences"], "jellyfinBase"), NAME)?;
        let key = kit::credential(payload, "jellyfinApiKey", "API key", NAME)?;
        let user = kit::credential(payload, "jellyfinUserID", "user ID", NAME)?;
        if !user.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(Fault::setup(NAME, "The user ID is the long code in the address of the user's page in the Jellyfin dashboard, not the user name."));
        }
        Ok(Self { base, user, key: key.replace(['"', '\\'], "") })
    }

    fn ask(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}{path}", self.base))
            .allow_http()
            .header("Authorization", format!("MediaBrowser Client=\"Tezbar\", Device=\"Tezbar\", DeviceId=\"tezbar\", Version=\"1\", Token=\"{}\"", self.key))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        kit::json(self.ask(Method::GET, path), NAME, &[&self.key]).await
    }

    async fn send(&self, request: Request) -> Result<Vec<u8>, Fault> {
        Ok(kit::call(request, NAME, &[&self.key]).await?.body)
    }

    fn page(&self, item: &Value) -> String {
        format!("{}/web/index.html#!/details?id={}&serverId={}", self.base, kit::part(text(item, "id")), kit::part(text(item, "server")))
    }
}

fn media_row(raw: &Value) -> Option<Value> {
    let id = text(raw, "Id");
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "server": text(raw, "ServerId"), "name": ui::clean_line(text(raw, "Name"), 300),
            "type": text(raw, "Type"), "year": raw["ProductionYear"].as_u64(),
            "watched": raw["UserData"]["Played"] == true, "favorite": raw["UserData"]["IsFavorite"] == true,
            "poster": raw["ImageTags"]["Primary"].as_str(),
        })
    })
}

fn task_row(raw: &Value) -> Option<Value> {
    let id = text(raw, "Id");
    (!id.is_empty() && raw["IsHidden"] != true).then(|| {
        let last = &raw["LastExecutionResult"];
        json!({
            "id": id, "name": text(raw, "Name"), "about": text(raw, "Description"), "category": text(raw, "Category"),
            "state": text(raw, "State"), "progress": raw["CurrentProgressPercentage"].as_f64(),
            "result": text(last, "Status"), "ended": text(last, "EndTimeUtc"),
        })
    })
}

/// What a remote command needs besides its name.
#[derive(Debug, PartialEq)]
enum Needs {
    Nothing,
    Text(&'static str),
    /// It needs something this extension cannot ask for, such as a track number.
    More,
}

fn needs(command: &str) -> Needs {
    match command {
        "DisplayMessage" => Needs::Text("Message"),
        "SendString" => Needs::Text("Text"),
        "SetVolume" => Needs::Text("Volume, 0 to 100"),
        "DisplayContent" | "SetAudioStreamIndex" | "SetSubtitleStreamIndex" | "SetRepeatMode" | "SetShuffleQueue"
        | "SetPlaybackOrder" | "SetMaxStreamingBitrate" | "PlayState" | "Play" | "PlayNext" | "PlayMediaSource" | "PlayTrailers" => Needs::More,
        _ => Needs::Nothing,
    }
}

/// "GoToSettings" as "Go to Settings"
fn words(command: &str) -> String {
    let mut out = String::new();
    for c in command.chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.push(c);
    }
    ui::clean_line(&out, 100).replace(" To ", " to ")
}

fn session_row(raw: &Value, now: chrono::DateTime<chrono::Utc>) -> Option<Value> {
    let (id, user) = (text(raw, "Id"), text(raw, "UserName"));
    let active = kit::when(text(raw, "LastActivityDate")).is_some_and(|at| (now - at).num_seconds() <= RECENT);
    if id.is_empty() || user.is_empty() || !active {
        return None;
    }
    let playing = &raw["NowPlayingItem"];
    let mut title = ui::clean_line(text(playing, "Name"), 200);
    if let Some(year) = playing["ProductionYear"].as_u64() {
        title.push_str(&format!(" ({year})"));
    }
    if let Some(series) = playing["SeriesName"].as_str().filter(|s| !s.is_empty()) {
        title = format!("{} - {title}", ui::clean_line(series, 200));
    }
    if let Some(rating) = playing["CommunityRating"].as_f64() {
        title.push_str(&format!(" {rating:.1}\u{2605}"));
    }
    let commands: Vec<&str> = kit::array(&raw["SupportedCommands"])
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| name.bytes().all(|b| b.is_ascii_alphanumeric()) && needs(name) != Needs::More)
        .collect();
    let state = match (playing.is_object(), raw["PlayState"]["IsPaused"] == true) {
        (true, true) => "Paused",
        (true, false) => "Playing",
        _ => "Idle",
    };
    Some(json!({
        "id": id, "user": ui::clean_line(user, 200), "playing": if playing.is_object() { title } else { String::new() },
        "state": state, "muted": raw["PlayState"]["IsMuted"] == true,
        "client": ui::clean_line(&format!("{} {}", text(raw, "Client"), text(raw, "ApplicationVersion")), 100),
        "device": ui::clean_line(text(raw, "DeviceName"), 100), "address": ui::clean_line(text(raw, "RemoteEndPoint"), 100),
        "commands": commands,
    }))
}

impl Jellyfin {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    async fn media(&self, server: &Server, screen: &mut Value) -> Result<(), Fault> {
        let collections = text(screen, "view") == "collections";
        let types = match (collections, text(screen, "type")) {
            (true, _) => "BoxSet",
            (_, "Movie") => "Movie",
            (_, "Series") => "Series",
            _ => "Movie,Series",
        };
        let start = if screen["appending"] == true { screen["next"].as_u64().unwrap_or(0) } else { 0 };
        let mut path = format!(
            "/Users/{}/Items?SortBy=SortName&SortOrder=Ascending&Recursive=true&ImageTypeLimit=1&EnableImageTypes=Primary&IncludeItemTypes={types}&StartIndex={start}&Limit={PAGE}",
            server.user
        );
        for (name, value) in [("SearchTerm", text(screen, "query")), ("ParentId", text(screen, "parent"))] {
            if !value.is_empty() {
                path.push_str(&format!("&{name}={}", kit::part(value)));
            }
        }
        let reply = server.get(&path).await.map_err(|fault| match fault.status {
            400 => Fault { settings: true, ..Fault::titled("Jellyfin Did Not Accept This", format!("The user ID in the settings is probably wrong. {}", fault.message)) },
            _ => fault,
        })?;
        let raw = kit::listed(&reply, "Items", NAME)?;
        let next = start + raw.len() as u64;
        screen["next"] = json!(next);
        screen["more"] = json!(!raw.is_empty() && reply["TotalRecordCount"].as_u64().is_some_and(|total| next < total));
        let rows: Vec<Value> = raw.iter().filter_map(media_row).collect();
        let posters = rows.iter().filter_map(|row| {
            let tag = row["poster"].as_str()?;
            let id = kit::part(text(row, "id"));
            let path = format!("/Items/{id}/Images/Primary?{POSTER}&tag={}", kit::part(tag));
            Some((poster(row), server.ask(Method::GET, &path)))
        });
        kit::fetch_pictures(posters.collect()).await;
        kit::collect(screen, rows);
        Ok(())
    }

    fn draw_media(&self, screen: &Value, view: &mut View) -> Page {
        let collections = text(screen, "view") == "collections";
        let mut gallery = Gallery::new();
        let mut groups = [("Movies", "Movie", vec![]), ("Shows", "Series", vec![]), ("Collections", "BoxSet", vec![])];
        for row in kit::array(&screen["rows"]) {
            let mut ids = vec![];
            if text(row, "type") == "BoxSet" {
                let target = json!({"view": "media", "server": true, "parent": row["id"], "name": row["name"], "type": ""});
                ids.push(view.action("View Items", "push", target));
            }
            ids.push(view.action("Open in Browser", "page", row.clone()));
            let (watched, favorite) = (row["watched"] == true, row["favorite"] == true);
            if text(row, "type") != "BoxSet" {
                ids.push(kit::button(view, if watched { "Mark as Unwatched" } else { "Mark as Watched" }, "watched", row.clone(), "w"));
            }
            ids.push(kit::button(view, if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", row.clone(), "f"));
            if text(row, "type") == "Movie" {
                ids.push(view.action("Copy Stream URL", "stream", row["id"].clone()));
            }
            ids.push(kit::refresh(view));
            let mut title = String::new();
            if watched && self.watched {
                title.push_str("\u{2705} ");
            }
            if favorite && self.favorite {
                title.push_str("\u{2764}\u{fe0f} ");
            }
            title.push_str(text(row, "name"));
            let year = row["year"].as_u64().map(|y| y.to_string()).unwrap_or_default();
            let tile = kit::tile(text(row, "id"), &title, &year, gallery.show(&poster(row), "Document"), ids);
            if let Some(group) = groups.iter_mut().find(|(_, kind, _)| *kind == text(row, "type")) {
                group.2.push(tile);
            }
        }
        let mut children: Vec<Value> = groups
            .into_iter()
            .filter(|(_, _, tiles)| !tiles.is_empty())
            .map(|(title, _, tiles)| ui::node("Grid.Section", json!({"title": title}), tiles))
            .collect();
        if children.is_empty() {
            let refresh = kit::refresh(view);
            children.push(ui::empty("Grid.EmptyView", "Nothing Found", "Jellyfin has nothing here for this search and filter.", &[refresh]));
        }
        let mut props = kit::server_search(if collections { "Search collections" } else { "Search movies and shows" });
        props["columns"] = json!(self.columns);
        if !collections {
            props["searchBarAccessory"] =
                kit::choice(view, "Type", "type", text(screen, "type"), true, &[("", "All"), ("Movie", "Movies"), ("Series", "Shows")]);
        }
        let title = match text(screen, "name") {
            "" if collections => "Collections",
            "" => "Movies and Shows",
            name => name,
        };
        Page::new(title, kit::paged(ui::node("Grid", props, children), screen))
    }

    fn draw_tasks(&self, screen: &Value, view: &mut View) -> Page {
        let (mut running, mut idle) = (vec![], vec![]);
        for row in kit::array(&screen["rows"]) {
            let active = text(row, "state") != "Idle";
            let first = if active { kit::danger(view, "Stop Task", "stop", row.clone()) } else { view.action("Run Task", "start", row.clone()) };
            let status = if active {
                row["progress"].as_f64().map_or_else(|| text(row, "state").to_owned(), |p| format!("{p:.0}%"))
            } else {
                text(row, "result").to_owned()
            };
            let ended = kit::stamp(text(row, "ended"));
            let color = match (active, text(row, "result")) {
                (true, _) => "Blue",
                (_, "Completed") => "Green",
                (_, "Failed") => "Red",
                _ => "SecondaryText",
            };
            let mut item = Row {
                id: text(row, "id"),
                title: text(row, "name"),
                icon: kit::icon(if active { "Clock" } else { "Circle" }, color),
                accessories: vec![kit::note(text(row, "category")), kit::tag(status.clone(), color)],
                keywords: vec![text(row, "category").to_owned()],
                actions: vec![first, kit::refresh(view)],
                ..Row::default()
            }
            .build();
            let rows = [
                ("Category", text(row, "category").to_owned()),
                ("State", text(row, "state").to_owned()),
                (if active { "Progress" } else { "Last Result" }, status),
                ("Last Run", ended),
            ];
            kit::aside(&mut item, &ui::escape_markdown(text(row, "about")), &rows);
            if active { running.push(item) } else { idle.push(item) }
        }
        let mut children = vec![];
        if !running.is_empty() {
            children.push(ui::section("Running", running));
        }
        if !idle.is_empty() {
            children.push(ui::section("Idle", idle));
        }
        let any = !children.is_empty();
        if !any {
            let refresh = kit::refresh(view);
            children.push(kit::nothing("No Tasks", "Jellyfin reports no scheduled tasks.", &[refresh]));
        }
        let root = kit::list(children, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search tasks"}));
        Page { poll: true, ..Page::new("Scheduled Tasks", root) }
    }

    fn draw_sessions(&self, screen: &Value, view: &mut View) -> Page {
        let mut children: Vec<Value> = vec![];
        for row in kit::array(&screen["rows"]) {
            let mut ids = vec![];
            if !kit::array(&row["commands"]).is_empty() {
                ids.push(view.action("Show Commands", "push", json!({"view": "commands", "session": row, "polls": false})));
            }
            ids.push(kit::refresh(view));
            let color = match text(row, "state") {
                "Playing" => "Green",
                "Paused" => "Orange",
                _ => "SecondaryText",
            };
            children.push(
                Row {
                    id: text(row, "id"),
                    title: text(row, "user"),
                    subtitle: text(row, "playing"),
                    icon: kit::icon("Person", color),
                    accessories: vec![
                        kit::tag(text(row, "state"), color),
                        kit::note(if row["muted"] == true { "Muted" } else { "" }),
                        kit::tag(text(row, "client"), "Green"),
                        kit::note(text(row, "device")),
                        kit::note(text(row, "address")),
                    ],
                    keywords: vec![text(row, "device").to_owned(), text(row, "playing").to_owned()],
                    actions: ids,
                }
                .build(),
            );
        }
        if children.is_empty() {
            let refresh = kit::refresh(view);
            children.push(kit::nothing("No Recent Sessions", "Nobody used Jellyfin in the last 16 minutes.", &[refresh]));
        }
        Page { poll: true, ..Page::new("Recent Sessions", kit::list(children, json!({"searchBarPlaceholder": "Search sessions"}))) }
    }
}

fn poster(row: &Value) -> String {
    format!("jellyfin:{}:{}", text(row, "id"), text(row, "poster"))
}

impl App for Jellyfin {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "list-collections" => json!({"view": "collections", "server": true}),
            "scheduled-tasks" => json!({"view": "tasks"}),
            "recent-sessions" => json!({"view": "sessions"}),
            _ => json!({"view": "media", "server": true, "type": ""}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        match text(screen, "view") {
            "tasks" => {
                let reply = kit::listed(&server.get("/ScheduledTasks").await?, "", NAME)?;
                screen["rows"] = reply.iter().filter_map(task_row).collect();
            }
            "sessions" => {
                let reply = kit::listed(&server.get(&format!("/Sessions?ActiveWithinSeconds={RECENT}")).await?, "", NAME)?;
                let now = chrono::Utc::now();
                screen["rows"] = reply.iter().filter_map(|raw| session_row(raw, now)).collect();
            }
            "commands" | "argument" => {}
            _ => self.media(server, screen).await?,
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "tasks" => self.draw_tasks(screen, view),
            "sessions" => self.draw_sessions(screen, view),
            "commands" => {
                let session = &screen["session"];
                let rows = kit::array(&session["commands"])
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| {
                        let action = match needs(name) {
                            Needs::Text(label) => view.action("Enter Value", "push", json!({"view": "argument", "session": session, "name": name, "label": label})),
                            _ => view.action("Send Command", "command", json!({"session": session, "name": name})),
                        };
                        Row { id: name, title: &words(name), actions: vec![action], ..Row::default() }.build()
                    })
                    .collect();
                let title = format!("{} on {}", text(session, "user"), text(session, "device"));
                Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": "Search commands"})))
            }
            "argument" => {
                let name = text(screen, "name");
                let submit = view.submit("Send", "command", json!({"session": screen["session"], "name": name}));
                let field = kit::field("TextField", "value", text(screen, "label"), screen, json!(""), json!({}));
                Page::new(words(name), kit::form(vec![field], vec![submit]))
            }
            _ => self.draw_media(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server()?;
        let id = kit::part(text(&data, "id"));
        match verb {
            "page" => {
                ui::open_url(ctx, &server.page(&data)).await?;
                Ok(After::Stay)
            }
            "stream" => {
                // The address works in any player because it carries the key; it goes to the clipboard only.
                let id = kit::part(data.as_str().unwrap_or_default());
                let address = format!("{}/Items/{id}/Download?ApiKey={}", server.base, kit::part(&server.key));
                Ok(After::Reply(ui::copy_text(ctx, &address, "Stream URL copied. It contains your API key.").await?))
            }
            "watched" | "favorite" => {
                let list = if verb == "watched" { "PlayedItems" } else { "FavoriteItems" };
                let on = data[verb] != true;
                let method = if on { Method::POST } else { Method::DELETE };
                server.send(server.ask(method, &format!("/Users/{}/{list}/{id}", server.user))).await?;
                for row in screen["rows"].as_array_mut().into_iter().flatten().filter(|row| row["id"] == data["id"]) {
                    row[verb] = json!(on);
                }
                let said = match (verb, on) {
                    ("watched", true) => "Marked as Watched",
                    ("watched", false) => "Marked as Unwatched",
                    (_, true) => "Added to Favorites",
                    _ => "Removed from Favorites",
                };
                Ok(After::Said(said.into(), text(&data, "name").into()))
            }
            "start" | "stop" => {
                let name = text(&data, "name");
                if verb == "stop" && !kit::confirm(ctx, &format!("Stop \"{name}\"?"), "The task ends before it is done.", "Stop Task").await? {
                    return Ok(After::Stay);
                }
                let method = if verb == "stop" { Method::DELETE } else { Method::POST };
                server.send(server.ask(method, &format!("/ScheduledTasks/Running/{id}"))).await?;
                Ok(After::Changed(if verb == "stop" { "Task Stopped" } else { "Task Started" }.into(), name.into()))
            }
            "command" => {
                let (session, name) = (&data["session"], text(&data, "name"));
                let mut arguments = json!({});
                let value = kit::given(payload, "value");
                if let Needs::Text(_) = needs(name) {
                    if value.is_empty() {
                        return Err(kit::invalid(screen, payload, &[("value", "Enter a value".into())]));
                    }
                    if name == "SetVolume" && !value.parse::<u8>().is_ok_and(|v| v <= 100) {
                        return Err(kit::invalid(screen, payload, &[("value", "Enter a whole number from 0 to 100".into())]));
                    }
                    kit::typed(screen, payload);
                    arguments = match name {
                        "DisplayMessage" => json!({"Header": "Message", "Text": value}),
                        "SetVolume" => json!({"Volume": value}),
                        _ => json!({"String": value}),
                    };
                }
                let device = text(session, "device");
                let question = format!("Send \"{}\" to {device}?", words(name));
                if !kit::confirm(ctx, &question, &format!("{} is signed in there and will notice it.", text(session, "user")), "Send").await? {
                    return Ok(After::Stay);
                }
                let path = format!("/Sessions/{}/Command", kit::part(text(session, "id")));
                let request = server.ask(Method::POST, &path);
                let body = json!({"Name": name, "ControllingUserId": server.user, "Arguments": arguments});
                server.send(request.body(tezbar_port_kit::web::Body::Json(body))).await?;
                Ok(After::Said("Command Sent".into(), format!("{} to {device}", words(name))))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let prefs = &payload["preferences"];
    let columns = match &prefs["columns"] {
        Value::Number(n) => n.as_u64(),
        other => other.as_str().and_then(|s| s.trim().parse().ok()),
    };
    let app = Jellyfin {
        server: Server::new(payload),
        command: command.into(),
        columns: columns.unwrap_or(6).clamp(1, 7),
        watched: prefs["showWatchedStatus"] != false,
        favorite: prefs["showFavoriteStatus"] != false,
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked_before_anything_is_sent() {
        let make = |base: &str, user: &str, key: &str| {
            Server::new(&json!({"preferences": {"jellyfinBase": base, "jellyfinUserID": user, "jellyfinApiKey": key}}))
        };
        assert_eq!(make("https://tv.example/jf/", "ab12", "k").map(|s| s.base).ok(), Some("https://tv.example/jf".into()));
        for (base, user, key) in [("", "ab", "k"), ("https://x.example", "", "k"), ("https://x.example", "ab", ""), ("https://x.example", "../Users", "k"), ("https://x.example", "ab", "ключ")] {
            assert!(make(base, user, key).is_err_and(|f| f.settings), "{base} {user} {key}");
        }
    }

    #[test]
    fn sessions_without_a_user_or_too_old_are_left_out() {
        let now = "2026-01-01T12:00:00Z".parse().unwrap();
        let mut raw = json!({
            "Id": "s", "UserName": "Аня", "LastActivityDate": "2026-01-01T11:50:00.1234567Z", "Client": "Web", "ApplicationVersion": "10",
            "NowPlayingItem": {"Name": "Pilot", "SeriesName": "Show", "ProductionYear": 2001, "CommunityRating": 7.26},
            "PlayState": {"IsPaused": true}, "SupportedCommands": ["GoHome", "SetAudioStreamIndex", "SetVolume", "bad name"],
        });
        let row = session_row(&raw, now).unwrap();
        assert_eq!((text(&row, "playing"), text(&row, "state")), ("Show - Pilot (2001) 7.3\u{2605}", "Paused"));
        assert_eq!(row["commands"], json!(["GoHome", "SetVolume"]));
        raw["LastActivityDate"] = json!("2026-01-01T11:00:00Z");
        assert!(session_row(&raw, now).is_none());
        assert!(session_row(&json!({"Id": "s", "LastActivityDate": "2026-01-01T12:00:00Z"}), now).is_none());
    }

    #[test]
    fn command_names_become_words() {
        assert_eq!(words("GoToSettings"), "Go to Settings");
        assert_eq!(words(""), "");
        assert_eq!(needs("Mute"), Needs::Nothing);
    }
}
