//! Finds teams, channels and people on the user's Rocket.Chat server and sets the own status.
use crate::{
    kit::{self, array, matches, note, tag, text, App, After, Fault, Page, Row, View},
    server::Server,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "Rocket.Chat";
/// A server that never says "that is all" is not asked for ever.
const PAGES: usize = 50;
const STATES: [(&str, &str, &str); 4] = [("online", "Online", "green"), ("away", "Away", "yellow"), ("busy", "Busy", "red"), ("offline", "Offline", "secondaryText")];

fn color(status: &str) -> &'static str {
    STATES.iter().find(|(name, ..)| *name == status).map_or("secondaryText", |(.., color)| color)
}

struct Account {
    server: Server,
    user: String,
    token: String,
}

impl Account {
    fn read(screen: &Value) -> Result<Self, Fault> {
        let server = Server::read(text(screen, "baseUrl"), SERVICE)?;
        let (user, token) = (text(screen, "userId").trim().to_owned(), text(screen, "accessToken").trim().to_owned());
        if user.is_empty() || token.is_empty() {
            return Err(Fault::setup("Access Token Missing", "Create a personal access token in your Rocket.Chat account and enter it with your user id in the settings.", None));
        }
        Ok(Self { server, user, token })
    }

    fn signed(&self, request: web::Request) -> web::Request {
        self.server.allow(request).header("X-Auth-Token", &self.token).header("X-User-Id", &self.user)
    }

    fn judged(reply: web::Reply) -> Result<Value, Fault> {
        if reply.status == 401 {
            return Err(Fault::setup("Not Signed In", "The Rocket.Chat server did not accept the user id and access token. Check them in the settings.", None));
        }
        let answer = kit::judge(reply, SERVICE)?;
        if !answer.is_object() || answer["success"] == false {
            return Err(Fault::titled("Unexpected Answer", "The server did not answer like Rocket.Chat. Check its address in the settings."));
        }
        Ok(answer)
    }

    async fn reply(&self, path: &str, pairs: &[(&str, &str)]) -> Result<web::Reply, String> {
        let address = kit::address(&format!("{}/api/v1/{path}", self.server.base), pairs);
        kit::read(|| self.signed(web::Request::get(&address))).await
    }

    async fn send(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let address = format!("{}/api/v1/{path}", self.server.base);
        Self::judged(kit::write(self.signed(web::Request::post(address, body))).await?)
    }

    /// All pages of a list, and whether the server stopped answering before the last one.
    async fn all(&self, path: &str, field: &str, count: &str, pairs: &[(&str, &str)]) -> Result<(Vec<Value>, bool), Fault> {
        let mut rows = vec![];
        let mut offset = 0;
        for _ in 0..PAGES {
            let start = offset.to_string();
            let page = [pairs, &[("count", count), ("offset", &start)]].concat();
            let answer = match self.reply(path, &page).await.map_err(Fault::from).and_then(Self::judged) {
                Ok(answer) => answer,
                // The server limits how often it can be asked. What came before is still useful.
                Err(_) if !rows.is_empty() => return Ok((rows, true)),
                Err(fault) => return Err(fault),
            };
            let got = array(&answer[field]);
            rows.extend(got.iter().map(small));
            offset += got.len();
            if got.is_empty() || answer["total"].as_u64().is_none_or(|total| offset as u64 >= total) {
                return Ok((rows, false));
            }
        }
        Ok((rows, true))
    }

    /// Servers from version 7 on read `type`, older ones read `query`. A server may refuse the
    /// parameter it does not know.
    async fn directory(&self, kind: &str) -> Result<(Vec<Value>, bool), Fault> {
        let query = json!({"type": kind}).to_string();
        let both = [("query", query.as_str()), ("type", kind)];
        for pairs in [&both[..], &both[1..]] {
            match self.all("directory", "result", "50", pairs).await {
                Err(fault) if fault.message.contains("HTTP 400") => {}
                result => return result,
            }
        }
        self.all("directory", "result", "50", &both[..1]).await
    }
}

/// The parts of a row that are shown. The rest is not kept.
fn small(row: &Value) -> Value {
    let field = |name: &str| ui::clean_line(text(row, name), 300);
    json!({
        "id": kit::id(&row["_id"]), "t": field("t"), "name": field("name"), "username": field("username"), "status": field("status"),
        "belongsTo": field("belongsTo"), "users": row["usersCount"].as_u64(), "active": row["active"] == true,
        "names": array(&row["usernames"]).iter().filter_map(Value::as_str).take(50).map(|name| ui::clean_line(name, 200)).collect::<Vec<_>>(),
    })
}

/// The people in a direct chat without the own name, unless somebody talks to themselves.
fn partners(chat: &Value, own: &str) -> Vec<String> {
    let names = kit::strings(&chat["names"]);
    if names.len() <= 1 { names } else { names.into_iter().filter(|name| name != own).collect() }
}

struct Search;

impl Search {
    fn picture(screen: &Value, path: &str, other: Value) -> Value {
        // The app only loads pictures over https.
        match Server::read(text(screen, "baseUrl"), SERVICE) {
            Ok(server) if server.base.starts_with("https://") => json!({"source": format!("{}/avatar/{path}?size=50", server.base)}),
            _ => other,
        }
    }

    fn room(screen: &Value, view: &mut View, room: &Value) -> Value {
        let (id, name) = (text(room, "id"), text(room, "name"));
        let base = Server::read(text(screen, "baseUrl"), SERVICE).map(|server| server.base).unwrap_or_default();
        let mut actions = vec![];
        // Public rooms have an address of their own.
        let place = if text(room, "t") == "c" { "channel" } else { "group" };
        kit::link(view, &mut actions, "Chat", &format!("{base}/{place}/{}", sdk::encode_component(name)));
        actions.push(kit::refresh(view));
        let users = room["users"].as_u64().map(|count| kit::plural(usize::try_from(count).unwrap_or(usize::MAX), "user"));
        Row {
            id,
            title: name,
            subtitle: text(room, "belongsTo"),
            icon: Self::picture(screen, &format!("room/{}", sdk::encode_component(id)), kit::icon("hashtag", "secondaryText")),
            accessories: vec![note(users.unwrap_or_default())],
            actions,
        }
        .build()
    }
}

fn person_icon(screen: &Value, name: &str) -> Value {
    Search::picture(screen, &sdk::encode_component(name), json!("raycast-person"))
}

impl App for Search {
    fn home(&self, payload: &Value) -> Value {
        home(payload)
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let account = Account::read(screen)?;
        let own = [("userId", account.user.as_str())];
        let (own, teams, channels, chats, people) = tokio::try_join!(
            async { Self::own(account.reply("users.info", &own).await?) },
            account.directory("teams"),
            account.directory("channels"),
            account.all("im.list", "ims", "100", &[("sort", r#"{"lm":-1}"#)]),
            account.all("users.list", "users", "100", &[]),
        )?;
        screen["own"] = json!(own);
        screen["cut"] = json!(teams.1 || channels.1 || chats.1 || people.1);
        for (name, rows) in [("teams", teams.0), ("channels", channels.0), ("chats", chats.0), ("people", people.0)] {
            screen[name] = json!(rows);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let rows = |kind: &str| array(&screen[kind]).iter();
        let count = |kind: &str| rows(kind).filter(|row| matches(query, text(row, "name"))).count();
        let (teams, channels) = (format!("Teams {}", count("teams")), format!("Channels {}", count("channels")));
        let mut all: Vec<(&str, &Value, String)> = vec![];
        all.extend(rows("teams").map(|row| (teams.as_str(), row, text(row, "name").to_owned())));
        all.extend(rows("channels").map(|row| (channels.as_str(), row, text(row, "name").to_owned())));
        if query.is_empty() {
            all.extend(rows("chats").map(|row| ("Direct Messages", row, String::new())));
        } else {
            all.extend(rows("people").filter(|row| row["active"] == true).map(|row| ("Users", row, format!("{} {}", text(row, "name"), text(row, "username")))));
        }
        let (shown, hidden) = kit::window(screen, all.into_iter(), |(.., words)| words.clone());
        let mut drawn = vec![];
        for (section, row, _) in shown {
            let node = match section {
                "Users" => {
                    let name = text(row, "username");
                    let status = text(row, "status");
                    let chat = view.action("Chat", "chat", name);
                    let again = kit::refresh(view);
                    let id = format!("user-{}", text(row, "id"));
                    Row { id: &id, title: name, icon: person_icon(screen, name), accessories: vec![tag(status, color(status))], actions: vec![chat, again], ..Row::default() }.build()
                }
                "Direct Messages" => {
                    let names = partners(row, text(screen, "own"));
                    let title = names.join(", ");
                    let status = match names.as_slice() {
                        [one] => rows("people").find(|person| text(person, "username") == one).map_or("", |person| text(person, "status")),
                        _ => "",
                    };
                    let icon = if let [one] = names.as_slice() { person_icon(screen, one) } else { kit::icon("people", "secondaryText") };
                    let mut actions = vec![];
                    let base = Server::read(text(screen, "baseUrl"), SERVICE).map(|server| server.base).unwrap_or_default();
                    kit::link(view, &mut actions, "Chat", &format!("{base}/direct/{}", sdk::encode_component(text(row, "id"))));
                    actions.push(kit::refresh(view));
                    Row { id: text(row, "id"), title: &title, icon, accessories: vec![tag(status, color(status))], actions, ..Row::default() }.build()
                }
                _ => Self::room(screen, view, row),
            };
            drawn.push((section.to_owned(), node));
        }
        let mut children = kit::sections(drawn);
        if children.is_empty() {
            let again = kit::refresh(view);
            children.push(kit::nothing(screen, "Nothing Found", "This server shows you no teams, channels or chats.", &[again]));
        }
        let hint = if screen["cut"] == true { "Search the part of the list the server sent" } else { "Search teams, channels and people" };
        Page::new("Search Rocket.Chat", kit::searchable(screen, hint, hidden, children))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let account = Account::read(screen)?;
        let answer = account.send("im.create", json!({"username": data})).await?;
        let room = [&answer["room"]["rid"], &answer["room"]["_id"]].into_iter().map(kit::id).find(|id| !id.is_empty());
        let room = room.ok_or_else(|| Fault::titled("No Chat", "The server did not say where the chat is."))?;
        ui::open_url(ctx, &format!("{}/direct/{}", account.server.base, sdk::encode_component(&room))).await?;
        Ok(After::Stay)
    }
}

impl Search {
    /// The own name, which is left out of the titles of direct chats.
    fn own(reply: web::Reply) -> Result<String, Fault> {
        Ok(text(&Account::judged(reply)?["user"], "username").to_owned())
    }
}

struct Status;

impl App for Status {
    fn home(&self, payload: &Value) -> Value {
        home(payload)
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let account = Account::read(screen)?;
        let answer = Account::judged(account.reply("users.getStatus", &[("userId", &account.user)]).await?)?;
        screen["status"] = json!(text(&answer, "status"));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (states, _) = kit::window(screen, STATES.iter(), |(_, title, _)| (*title).to_owned());
        let again = kit::refresh(view);
        let rows: Vec<Value> = states
            .into_iter()
            .map(|(status, title, color)| {
                let subtitle = if text(screen, "status") == *status { "Current status" } else { "" };
                let set = view.action("Set Status", "set", *status);
                Row { id: status, title, subtitle, icon: kit::icon("circle-filled", color), actions: vec![set, again.clone()], ..Row::default() }.build()
            })
            .collect();
        let children = if rows.is_empty() { vec![kit::nothing(screen, "", "", &[again])] } else { vec![ui::section("User Status", rows)] };
        Page::new("Set Status", kit::searchable(screen, "Search statuses", false, children))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let account = Account::read(screen)?;
        // Rocket.Chat wants a message with every status. This is the one of the original.
        account.send("users.setStatus", json!({"message": "My status update", "status": data})).await?;
        let title = STATES.iter().find(|(status, ..)| data == *status).map_or("Changed", |(_, title, _)| title);
        screen["status"] = data;
        Ok(After::Said("Status set".into(), title.into()))
    }
}

fn home(payload: &Value) -> Value {
    let preferences = &payload["preferences"];
    json!({
        "server": true, "local": true, "baseUrl": text(preferences, "baseUrl"),
        "userId": text(preferences, "userId"), "accessToken": text(preferences, "accessToken"),
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "set-status" {
        return kit::serve(&Status, ctx, op, payload, state).await;
    }
    kit::serve(&Search, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_is_named_after_the_others() {
        let chat = |names: Value| small(&json!({"_id": "r", "usernames": names}));
        assert_eq!(partners(&chat(json!(["me", "ann", 7, "bob"])), "me"), ["ann", "bob"]);
        assert_eq!(partners(&chat(json!(["me"])), "me"), ["me"]);
        assert!(partners(&chat(json!("me")), "me").is_empty());
    }

    #[test]
    fn rows_keep_only_what_is_shown() {
        let row = small(&json!({"_id": "a", "name": "Ёж\n😀", "usersCount": 3, "emails": [{"address": "x@example.com"}], "active": true}));
        assert_eq!((text(&row, "name"), row["users"].as_u64(), row["active"] == true), ("Ёж 😀", Some(3), true));
        assert!(!row.to_string().contains("example.com"));
        assert_eq!(small(&json!([1]))["id"], "");
        assert_eq!((color("busy"), color("x")), ("red", "secondaryText"));
    }
}
