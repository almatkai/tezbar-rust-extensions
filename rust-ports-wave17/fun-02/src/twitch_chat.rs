//! Twitch Chat: reads the chat of a channel while the command is open.
//!
//! Twitch lets everybody read without an account under a name such as "justinfan123". The chat is
//! IRC over a WebSocket. Everything in it comes from strangers, so its size is limited and nothing
//! in it is ever an address or an action.
use crate::{clock::put, random, shared};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::time::{timeout, Instant};
use tokio_tungstenite::{
    tungstenite::{
        handshake::derive_accept_key,
        protocol::{Role, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};

/// How many messages are shown; older ones are forgotten.
const SHOWN: usize = 100;
const LARGEST: usize = 64 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(15);
/// A silent connection is asked whether it is still there after this time.
const SILENCE: Duration = Duration::from_secs(60);
/// A channel that exists is there at once.
const PATIENCE: Duration = Duration::from_secs(10);
/// The list is drawn at most this often, however fast the chat is.
const PACE: Duration = Duration::from_millis(500);
const ATTEMPTS: u32 = 5;
/// The first pause between two attempts; each further one is twice as long.
const PAUSE: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { 1000 });
const CLOSED: &str = "Twitch closed the connection";

// ---- What Twitch sends ----

#[derive(Debug, PartialEq)]
struct Chat {
    number: u64,
    user: String,
    text: String,
    colour: String,
}

/// One line of IRC: `@tags :nick!user@host COMMAND parameters :text`.
#[derive(Debug, Default, PartialEq)]
struct Line<'a> {
    tags: &'a str,
    sender: &'a str,
    command: &'a str,
    text: &'a str,
}

fn parse(line: &str) -> Line<'_> {
    let (mut out, mut rest) = (Line::default(), line.trim_end_matches(['\r', '\n']));
    if let Some(tagged) = rest.strip_prefix('@') {
        (out.tags, rest) = tagged.split_once(' ').unwrap_or((tagged, ""));
    }
    if let Some(sent) = rest.trim_start().strip_prefix(':') {
        let (prefix, after) = sent.split_once(' ').unwrap_or((sent, ""));
        (out.sender, rest) = (prefix.split('!').next().unwrap_or_default(), after);
    }
    let (head, text) = rest.split_once(" :").unwrap_or((rest, ""));
    out.command = head.split_whitespace().next().unwrap_or_default();
    // A line without parameters before its text, such as "PING :server".
    out.text = text;
    out
}

/// One line without characters that could turn or hide the text around it.
fn clean(text: &str, longest: usize) -> String {
    let harmless = |letter: &char| !matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
    let text: String = text.chars().filter(harmless).take(longest).collect();
    ui::clean_line(&text, longest * 4)
}

fn colour(tags: &str) -> &str {
    let colour = tags.split(';').find_map(|tag| tag.strip_prefix("color=")).unwrap_or_default();
    let right = colour.len() == 7 && colour.starts_with('#') && colour.bytes().skip(1).all(|byte| byte.is_ascii_hexdigit());
    if right { colour } else { "" }
}

// ---- The room ----

#[derive(Clone, Debug, PartialEq)]
enum Status {
    Connecting,
    Open,
    /// The connection is lost and will be made again.
    Again(String),
    Failed(String),
}

struct Room {
    status: Status,
    /// What Twitch says about the channel, for example that it is suspended.
    note: String,
    chats: VecDeque<Chat>,
    next: u64,
}

impl Room {
    fn new() -> Self {
        Room { status: Status::Connecting, note: String::new(), chats: VecDeque::new(), next: 1 }
    }

    /// Takes a line, and says whether the picture has changed.
    fn take(&mut self, line: &Line) -> bool {
        match line.command {
            "PRIVMSG" => {
                // The original leaves out "/me" messages, and so do we.
                let (user, text) = (clean(line.sender, 50), clean(line.text, 1000));
                if user.is_empty() || text.is_empty() || line.text.starts_with('\u{1}') {
                    return false;
                }
                self.chats.push_front(Chat { number: self.next, user, text, colour: colour(line.tags).to_owned() });
                self.chats.truncate(SHOWN);
                self.next += 1;
                self.status = Status::Open;
            }
            "ROOMSTATE" | "366" => {
                self.status = Status::Open;
                self.note.clear();
            }
            "NOTICE" => self.note = clean(line.text, 300),
            _ => return false,
        }
        true
    }
}

static ROOMS: Mutex<BTreeMap<u64, Room>> = Mutex::new(BTreeMap::new());

fn rooms() -> MutexGuard<'static, BTreeMap<u64, Room>> {
    ROOMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Changes a room that is still open.
fn change(id: u64, change: impl FnOnce(&mut Room)) {
    if let Some(room) = rooms().get_mut(&id) {
        change(room);
    }
}

// ---- The connection ----

type Socket = WebSocketStream<reqwest::Upgraded>;

#[cfg(not(any(test, feature = "fixture-network")))]
fn place() -> Result<String, String> {
    Ok("https://irc-ws.chat.twitch.tv/".into())
}

/// In test builds only the server of the test is reached, never the real one.
#[cfg(any(test, feature = "fixture-network"))]
fn place() -> Result<String, String> {
    std::env::var("TEZBAR_PORT_TWITCH").map(|server| format!("http://{server}/")).map_err(|_| "This test has no Twitch".into())
}

async fn reach() -> Result<Socket, String> {
    let mut client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).http1_only();
    if cfg!(feature = "fixture-network") {
        client = client.no_proxy();
    }
    let client = client.build().map_err(|_| "Tezbar could not prepare the connection")?;
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).map_err(|_| "The system could not produce random numbers")?;
    let key = STANDARD.encode(key);
    let request = client.get(place()?).header("Connection", "Upgrade").header("Upgrade", "websocket");
    let request = request.header("Sec-WebSocket-Version", "13").header("Sec-WebSocket-Key", &key).header("User-Agent", "Tezbar-Extension/0.1");
    let reply = request.send().await.map_err(|_| "Twitch could not be reached. Check your connection")?;
    let proof = reply.headers().get("sec-websocket-accept").is_some_and(|proof| proof == derive_accept_key(key.as_bytes()).as_str());
    if reply.status().as_u16() != 101 || !proof {
        return Err(format!("Twitch refused the connection (HTTP {})", reply.status().as_u16()));
    }
    let pipe = reply.upgrade().await.map_err(|_| CLOSED)?;
    let config = WebSocketConfig::default().max_message_size(Some(LARGEST)).max_frame_size(Some(LARGEST));
    Ok(WebSocketStream::from_raw_socket(pipe, Role::Client, Some(config)).await)
}

async fn say(socket: &mut Socket, line: String) -> Result<(), String> {
    match timeout(HANDSHAKE, socket.send(Message::text(line))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(CLOSED.into()),
    }
}

/// Reads until the connection ends, and says why it did.
async fn follow(session: &ExtensionContext, id: u64, channel: &str) -> Result<(), String> {
    let mut socket = timeout(HANDSHAKE, reach()).await.map_err(|_| "Twitch does not answer")??;
    let guest = 10_000 + random::below(80_000)?;
    for line in ["CAP REQ :twitch.tv/tags twitch.tv/commands".to_owned(), format!("NICK justinfan{guest}"), format!("JOIN #{channel}")] {
        say(&mut socket, line).await?;
    }
    let (joined, mut drawn, mut changed, mut asked, mut warned) = (Instant::now(), Instant::now(), false, false, false);
    loop {
        let wait = if changed {
            PACE.saturating_sub(drawn.elapsed())
        } else if warned {
            SILENCE
        } else {
            PATIENCE
        };
        match timeout(wait, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                asked = false;
                for line in text.as_str().lines() {
                    let line = parse(line);
                    match line.command {
                        "PING" => say(&mut socket, format!("PONG :{}", clean(line.text, 200))).await?,
                        "RECONNECT" => return Err("Twitch is restarting".into()),
                        _ => change(id, |room| changed |= room.take(&line)),
                    }
                }
            }
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => return Err(CLOSED.into()),
            Ok(Some(Ok(_))) => asked = false,
            Err(_) if changed => {}
            Err(_) if !warned && joined.elapsed() >= PATIENCE => {
                warned = true;
                change(id, |room| {
                    if room.status == Status::Connecting && room.note.is_empty() {
                        room.note = "Twitch has not confirmed this channel. Its name may be wrong".into();
                        changed = true;
                    }
                });
            }
            Err(_) if warned && asked => return Err("Twitch does not answer".into()),
            Err(_) if warned => {
                asked = true;
                say(&mut socket, "PING :tezbar".into()).await?;
            }
            Err(_) => {}
        }
        if changed && drawn.elapsed() >= PACE {
            (changed, drawn) = (false, Instant::now());
            if session.invalidate().is_err() {
                return Ok(());
            }
        }
    }
}

/// Keeps the chat open as long as the command is. The app ends this work with the session.
async fn listen(session: ExtensionContext, id: u64, channel: String) {
    let mut failures = 0;
    while let Err(reason) = follow(&session, id, &channel).await {
        let was_open = rooms().get(&id).is_some_and(|room| room.status == Status::Open);
        failures = if was_open { 1 } else { failures + 1 };
        let last = failures >= ATTEMPTS;
        change(id, |room| room.status = if last { Status::Failed(reason) } else { Status::Again(reason) });
        if session.invalidate().is_err() || last {
            return;
        }
        tokio::time::sleep(PAUSE * 2u32.saturating_pow(failures - 1)).await;
        change(id, |room| room.status = Status::Connecting);
    }
}

fn enter(ctx: &ExtensionContext, state: &mut Value, channel: &str) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    leave(state);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    rooms().insert(id, Room::new());
    put(state, "room", id);
    let started = ctx.spawn(listen(ctx.clone(), id, channel.to_owned()));
    if started.is_err() {
        leave(state);
    }
    started
}

fn leave(state: &mut Value) {
    if let Some(id) = state["room"].as_u64() {
        rooms().remove(&id);
    }
    put(state, "room", Value::Null);
}

// ---- Screen ----

/// The name of a channel, also from its address.
fn channel(input: &str) -> Option<String> {
    let name = input.trim().trim_end_matches('/');
    let name = name.rsplit_once("twitch.tv/").map_or(name, |(_, name)| name).trim_start_matches(['#', '@']).to_ascii_lowercase();
    ((1..=25).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')).then_some(name)
}

/// The ids never change, so that a key press never meets an old one while the chat runs on.
fn draw(channel: &str, room: &Room, query: &str) -> Value {
    let action = |id: &str, title: &str| json!({"kind": "action", "id": id, "title": title});
    let mut actions = vec![action("open-chat", "Open Chat in Browser")];
    let open = shared::row("open", "Open Chat in Browser", &format!("twitch.tv/{channel}"), &[], &["open-chat".into()]);
    let mut rows = vec![shared::with_icon(open, "💬")];
    let ending = |text: &str| format!("{}.", text.trim_end_matches('.'));
    let news = match &room.status {
        _ if !room.note.is_empty() => Some(("⚠️", ending(&room.note))),
        Status::Connecting => Some(("⏳", "Connecting to the chat…".into())),
        Status::Again(reason) => Some(("⏳", format!("{} Trying again…", ending(reason)))),
        Status::Failed(reason) => Some(("⚠️", ending(reason))),
        Status::Open if room.chats.is_empty() => Some(("⏳", "Waiting for messages…".into())),
        Status::Open => None,
    };
    if let Some((icon, text)) = news {
        let mut ids = vec!["open-chat".to_owned()];
        if matches!(room.status, Status::Failed(_)) {
            actions.push(action("retry", "Try Again"));
            ids.insert(0, "retry".into());
        }
        rows.push(shared::with_icon(shared::row("status", &text, "", &[], &ids), icon));
    }
    for chat in room.chats.iter().filter(|chat| shared::matches(&chat.user, query)) {
        let mut row = shared::row(&format!("chat-{}", chat.number), &chat.user, &chat.text, &[], &[]);
        row["props"]["icon"] = if chat.colour.is_empty() { json!("raycast-circle-16") } else { json!({"source": "raycast-circle-16", "tintColor": chat.colour}) };
        rows.push(row);
    }
    let props = json!({"searchBarPlaceholder": "Filter users", "filtering": false, "__hasServerSearch": true, "isLoading": room.status == Status::Connecting});
    sdk::view(&format!("{channel}'s Chat"), ui::node("List", props, rows), actions)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(channel) = channel(ui::text(&payload["preferences"], "streamName")) else {
        if op == "extension:invoke-action" {
            return shared::open_settings(ctx).await;
        }
        let action = json!({"kind": "action", "id": "settings", "title": "Open Extension Settings"});
        let empty = ui::empty("List.EmptyView", "No Channel", "Enter the name of a Twitch channel in the settings of this extension.", &["settings".into()]);
        return Ok(sdk::view("Twitch Chat", ui::node("List", json!({"actionIds": ["settings"]}), vec![empty]), vec![action]));
    };
    match (op, ui::text(payload, "actionId")) {
        ("extension:run-command", _) => {
            leave(state);
            *state = json!({"q": ui::bounded(ui::text(payload, "searchText"), 200)});
            enter(ctx, state, &channel)?;
        }
        ("extension:search-text-changed", _) => put(state, "q", ui::bounded(ui::text(payload, "searchText"), 200)),
        ("extension:invoke-action", "retry") => enter(ctx, state, &channel)?,
        ("extension:invoke-action", "open-chat") => {
            let done = ui::open_url(ctx, &format!("https://www.twitch.tv/popout/{channel}/chat")).await?;
            // The browser goes on from here.
            leave(state);
            let _ = ctx.pop_to_root(true).await;
            return Ok(done);
        }
        ("extension:refresh-session" | "extension:invoke-action", _) => {}
        ("extension:dispose-session", _) => {
            leave(state);
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    let rooms = rooms();
    let Some(room) = state["room"].as_u64().and_then(|id| rooms.get(&id)) else { return Ok(sdk::unchanged()) };
    Ok(draw(&channel, room, ui::text(state, "q")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_come_from_addresses_too() {
        for (input, expected) in [("xqc", Some("xqc")), (" https://www.twitch.tv/Some_One/ ", Some("some_one")), ("#a", Some("a")), ("", None), ("a b", None), ("a\r\nJOIN #b", None), ("../../x", None), ("имя", None)] {
            assert_eq!(channel(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn lines_are_taken_apart() {
        let line = parse("@badges=;color=#FF7F50;mod=0 :ada!ada@ada.tmi.twitch.tv PRIVMSG #xqc :hi: there :)\r\n");
        assert_eq!(line, Line { tags: "badges=;color=#FF7F50;mod=0", sender: "ada", command: "PRIVMSG", text: "hi: there :)" });
        assert_eq!((parse("PING :tmi.twitch.tv").command, parse("PING :tmi.twitch.tv").text), ("PING", "tmi.twitch.tv"));
        assert_eq!(parse(":tmi.twitch.tv 366 a #a :End").command, "366");
        for odd in ["", "@", ":", "@a", ":a", " ", " :", "@ : :", "@x :y"] {
            assert!(!matches!(parse(odd).command, "PRIVMSG" | "PING"), "{odd}");
        }
        assert_eq!((colour("color=#FF7F50"), colour("a=1;color="), colour("color=#12345g"), colour("color=url(x)")), ("#FF7F50", "", "", ""));
    }

    #[test]
    fn the_room_keeps_the_newest_messages() {
        let mut room = Room::new();
        assert!(room.take(&parse(":tmi ROOMSTATE #a")) && room.status == Status::Open);
        for number in 0..250 {
            assert!(room.take(&parse(&format!(":u{number}!u@h PRIVMSG #a :text {number}"))));
        }
        assert_eq!((room.chats.len(), room.chats[0].user.as_str(), room.chats[0].number), (SHOWN, "u249", 250));
        for ignored in [":a!a@h PRIVMSG #a :\u{1}ACTION waves\u{1}", ":a!a@h PRIVMSG #a :", ":a!a@h PRIVMSG #a :\u{202e}\u{200b}", "PRIVMSG #a :x", ":a!a@h JOIN #a", ""] {
            assert!(!room.take(&parse(ignored)), "{ignored}");
        }
        assert!(room.take(&parse(&format!(":{}!a@h PRIVMSG #a :{}", "n".repeat(5000), "\u{202e}<b>ж".repeat(5000)))));
        assert!(room.chats[0].user.len() == 50 && room.chats[0].text.chars().count() <= 1000 && !room.chats[0].text.contains('\u{202e}'));
    }

    #[test]
    fn the_list_says_what_is_going_on() {
        let mut room = Room::new();
        let rows = |room: &Room, query: &str| -> Vec<String> { shared::list(&draw("a", room, query)["root"]["children"]).iter().map(|row| ui::text(&row["props"], "title").to_owned()).collect() };
        assert_eq!(rows(&room, ""), ["Open Chat in Browser", "Connecting to the chat…"]);
        room.take(&parse(":tmi NOTICE #a :This channel is suspended."));
        assert_eq!(rows(&room, "")[1], "This channel is suspended.");
        room.take(&parse(":tmi ROOMSTATE #a"));
        assert_eq!(rows(&room, "")[1], "Waiting for messages…");
        room.take(&parse("@color=#FF0000 :ada!a@h PRIVMSG #a :hi"));
        room.take(&parse(":bob!a@h PRIVMSG #a :ada"));
        assert_eq!((rows(&room, ""), rows(&room, "ADA")), (vec!["Open Chat in Browser".to_owned(), "bob".into(), "ada".into()], vec!["Open Chat in Browser".into(), "ada".into()]));
        room.status = Status::Failed("Twitch does not answer".into());
        let view = draw("a", &room, "");
        assert_eq!(view["root"]["children"][1]["props"]["actionIds"], json!(["retry", "open-chat"]));
        assert_eq!(view["root"]["children"][3]["props"]["icon"], json!({"source": "raycast-circle-16", "tintColor": "#FF0000"}));
    }
}
