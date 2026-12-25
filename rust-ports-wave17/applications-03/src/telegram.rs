//! Telegram as the user's own account: chats, messages, attachments and sending.
mod client;
mod content;
mod login;
mod transfer;

use crate::kit::{self, array, icon, note, tag, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, NaiveDate};
use client::{Client, Settings, Trouble};
use grammers_tl_types::{self as tl, enums};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::time::Instant;

pub use client::start;

/// Messages of one page.
const PAGE: i32 = 50;
const LONGEST_MESSAGE: usize = 4096;
const LONGEST_CAPTION: usize = 1024;
const MOST_FILES: usize = 10;

struct Telegram<'a> {
    command: &'a str,
    preferences: &'a Value,
}

fn saved_messages() -> Value {
    json!({"key": "self", "peer": {"kind": "self"}, "title": "Saved Messages", "kind": "Saved", "write": true})
}

fn messages_of(chat: &Value) -> Value {
    json!({"kind": "messages", "chat": chat, "server": true, "query": ""})
}

/// What later screens need to know about a chat.
fn brief(chat: &Value) -> Value {
    json!({"key": chat["key"], "peer": chat["peer"], "title": chat["title"], "kind": chat["kind"], "username": chat["username"], "write": chat["write"]})
}

fn set(screen: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(fields) = screen.as_object_mut() {
        fields.insert(key.into(), value.into());
    }
}

impl App for Telegram<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "browse-chats" => json!({"kind": "chats"}),
            "send-message" => json!({"kind": "send"}),
            "view-saved-messages" => messages_of(&saved_messages()),
            "send-saved-message" => json!({"kind": "send", "chat": saved_messages()}),
            _ => json!({"kind": "account", "login": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["login"] == true {
            if !self.sign_in(ctx, screen).await? {
                return Ok(());
            }
            set(screen, "login", false);
        }
        let Some(client) = Client::signed_in(ctx, self.preferences).await? else {
            set(screen, "out", true);
            return Ok(());
        };
        set(screen, "out", false);
        let result = match text(screen, "kind") {
            "chats" => load_chats(&client, screen).await,
            "messages" => load_messages(&client, screen).await,
            "send" if screen["chat"].is_null() => load_chats(&client, screen).await,
            "account" => load_account(&client, screen).await,
            "message" => {
                load_picture(&client, screen).await;
                Ok(())
            }
            _ => Ok(()),
        };
        match result {
            Err(trouble) if trouble.signed_out() => {
                client::forget(ctx).await?;
                set(screen, "out", true);
                Ok(())
            }
            other => other.map_err(Fault::from),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["login"] == true {
            return draw_login(view);
        }
        if screen["out"] == true {
            return draw_signed_out(view);
        }
        match text(screen, "kind") {
            "chats" => draw_chats(screen, view),
            "messages" => draw_messages(screen, view),
            "message" => draw_message(screen, view),
            "send" => draw_send(screen, view),
            _ => draw_account(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "signin" => {
                set(screen, "login", true);
                set(screen, "started", false);
                Ok(After::Reload)
            }
            "password" => {
                let password = text(&payload["formValues"], "password").to_owned();
                if password.is_empty() {
                    return Err(Fault::titled("Password Needed", "Enter the password of your two-step verification."));
                }
                if login::password(ctx, password).await? {
                    Ok(After::Reload)
                } else {
                    Err(Fault::titled("Wrong Password", "This is not the password of your two-step verification."))
                }
            }
            "signout" => self.sign_out(ctx, screen).await,
            "details" => {
                let shown = screen["details"] != true;
                set(screen, "details", shown);
                Ok(After::Redraw)
            }
            "older" => {
                set(screen, "before", data);
                Ok(After::Reload)
            }
            "newest" => {
                set(screen, "before", Value::Null);
                Ok(After::Reload)
            }
            "view" => {
                let message = found(screen, &data)?;
                Ok(After::Push(json!({"kind": "message", "chat": screen["chat"], "rows": [message]})))
            }
            "attachment" => {
                let message = found(screen, &data)?;
                self.open_attachment(ctx, &message).await
            }
            "send" => self.send(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

fn found(screen: &Value, id: &Value) -> Result<Value, Fault> {
    let message = array(&screen["rows"]).iter().find(|m| &m["id"] == id);
    message.cloned().ok_or_else(|| "This message is no longer shown. Refresh the list.".into())
}

// ---- Account -----------------------------------------------------------------------------------

impl Telegram<'_> {
    /// Goes on with signing in. `true` once somebody is signed in.
    async fn sign_in(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<bool, Fault> {
        let settings = Settings::read(self.preferences)?;
        if screen["started"] != true {
            if Client::signed_in(ctx, self.preferences).await?.is_some() {
                return Ok(true);
            }
            login::begin(ctx, settings)?;
            set(screen, "started", true);
        }
        Ok(login::stage()["step"] == "done")
    }

    async fn sign_out(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let message = "Tezbar forgets this account and Telegram ends the session. Your chats stay as they are.";
        if !kit::confirm(ctx, "Sign out of Telegram?", message, "Sign Out").await? {
            return Ok(After::Stay);
        }
        let told = match Client::signed_in(ctx, self.preferences).await {
            Ok(Some(client)) => client.ask(&tl::functions::auth::LogOut {}).await.map(|_| ()),
            _ => Err(Trouble::Offline),
        };
        client::forget(ctx).await?;
        login::reset();
        set(screen, "out", true);
        Ok(match told {
            Err(trouble) if !trouble.signed_out() => {
                After::Said("Signed Out Here Only".into(), "Telegram was not reached. End the session under Settings, Devices in Telegram.".into())
            }
            _ => After::Said("Signed Out".into(), String::new()),
        })
    }

    async fn client(&self, ctx: &ExtensionContext) -> Result<Arc<Client>, Fault> {
        Client::signed_in(ctx, self.preferences).await?.ok_or_else(|| Fault::titled("Signed Out", "Sign in to Telegram first."))
    }

    async fn open_attachment(&self, ctx: &ExtensionContext, message: &Value) -> Result<After, Fault> {
        let media = &message["media"];
        let name = transfer::file_name(media, &kit::show(&message["id"]));
        let folder = ctx.paths.temp_dir.join("telegram-files");
        let client = self.client(ctx).await?;
        let path = transfer::download(&client, media, &folder, &name).await?;
        let path = path.to_str().ok_or("The path of the saved file cannot be opened.")?;
        // A program or a page from a stranger must not start by itself.
        let reply = if transfer::harmless(&name) { sdk::open(ctx, path).await? } else { ctx.host("host.shell.reveal", json!({"path": path})).await? };
        ui::checked(reply, "The file was saved, but nothing could open it")?;
        Ok(After::Stay)
    }
}

async fn load_account(client: &Client, screen: &mut Value) -> Result<(), Trouble> {
    let name = login::whoami(client).await?;
    set(screen, "name", name);
    Ok(())
}

fn draw_login(view: &mut View) -> Page {
    let stage = login::stage();
    let mut page = match text(&stage, "step") {
        "password" => {
            let hint = text(&stage, "hint");
            let mut fields = vec![kit::describe("Almost There", "This account has two-step verification. Enter its password. It is used once and not saved.")];
            if !hint.is_empty() {
                fields.push(kit::describe("Your Hint", hint));
            }
            fields.push(ui::node("Form.PasswordField", json!({"id": "password", "title": "Password", "required": true}), vec![]));
            let actions = vec![view.submit("Sign In", "password", Value::Null), view.action("Start Over", "signin", Value::Null)];
            return Page::new("Two-Step Verification", kit::form(fields, actions));
        }
        "failed" => {
            let mut actions = vec![view.action("Try Again", "signin", Value::Null)];
            if stage["settings"] == true {
                actions.insert(0, view.action("Open Settings", "settings", Value::Null));
                actions.push(view.action("Get API ID and Hash", "open", client::APPS_PAGE));
            }
            let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(&stage, "title")), ui::escape_markdown(text(&stage, "message")));
            return Page::new("Sign In", kit::detail(&markdown, &[], actions));
        }
        "code" => {
            let link = text(&stage, "link");
            let Some(drawing) = login::drawing(link) else {
                return Page::new("Sign In", kit::detail("# No QR Code\n\nThe code could not be drawn.", &[], vec![view.action("Try Again", "signin", Value::Null)]));
            };
            let markdown = format!(
                "# Scan with Telegram\n\n![QR code]({})\n\n1. Open Telegram on your phone\n2. Go to **Settings**, then **Devices**\n3. Choose **Link Desktop Device** and scan this code\n\nThe code renews itself.",
                kit::svg(&drawing)
            );
            let actions = vec![view.action("Refresh", "refresh", Value::Null), view.action("Open in Telegram on This Computer", "launch", link)];
            Page::new("Sign In", kit::detail(&markdown, &[], actions))
        }
        _ => Page::new("Sign In", kit::detail("# Connecting to Telegram\n\nThe QR code appears in a moment.", &[], vec![kit::refresh(view)])),
    };
    // The task that waits for the phone also asks for a redraw itself.
    page.poll = Some(2000);
    page
}

fn draw_signed_out(view: &mut View) -> Page {
    let actions = vec![view.action("Sign In", "signin", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let markdown = "# Not Signed In\n\nSign in by scanning a QR code with Telegram on your phone.";
    Page::new("Telegram", kit::detail(markdown, &[], actions))
}

fn draw_account(screen: &Value, view: &mut View) -> Page {
    let name = text(screen, "name");
    let actions = vec![
        view.action("Browse Chats", "push", json!({"kind": "chats"})),
        view.action("Saved Messages", "push", messages_of(&saved_messages())),
        view.action("Send Message", "push", json!({"kind": "send"})),
        kit::refresh(view),
        kit::danger(view, "Sign Out", "signout", Value::Null),
    ];
    let markdown = format!("# Signed In\n\nTezbar uses the account **{}**.", ui::escape_markdown(if name.is_empty() { "without a name" } else { name }));
    Page::new("Telegram", kit::detail(&markdown, &[], actions))
}

// ---- Chats -------------------------------------------------------------------------------------

async fn load_chats(client: &Client, screen: &mut Value) -> Result<(), Trouble> {
    let request = tl::functions::messages::GetDialogs {
        exclude_pinned: false,
        folder_id: None,
        offset_date: 0,
        offset_id: 0,
        offset_peer: enums::InputPeer::Empty,
        limit: 100,
        hash: 0,
    };
    let found = content::chats(client.ask(&request).await?);
    set(screen, "chats", found);
    Ok(())
}

fn at(unix: &Value) -> Option<DateTime<Local>> {
    Some(DateTime::from_timestamp(unix.as_i64()?, 0)?.with_timezone(&Local))
}

/// The time today, the day otherwise.
fn when(unix: &Value) -> String {
    let Some(at) = at(unix).filter(|_| unix != &json!(0)) else { return String::new() };
    let now = Local::now();
    let format = if at.date_naive() == now.date_naive() { "%H:%M" } else if at.format("%Y").to_string() == now.format("%Y").to_string() { "%-d %b" } else { "%-d %b %Y" };
    at.format(format).to_string()
}

/// One line for a message: its text, or what is attached.
fn line(message: &Value) -> String {
    let body = ui::clean_line(text(message, "text"), 300);
    let media = &message["media"];
    let attached = [text(media, "kind"), text(media, "name"), text(media, "about")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(": ");
    match (body.is_empty(), attached.is_empty()) {
        (false, _) => body,
        (true, false) => ui::clean_line(&attached, 300),
        (true, true) => Some(text(message, "note")).filter(|s| !s.is_empty()).unwrap_or("Message without text").to_owned(),
    }
}

fn telegram_link(chat: &Value) -> Option<String> {
    let name = chat["username"].as_str().filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))?;
    Some(format!("tg://resolve?domain={name}"))
}

fn draw_chats(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let mut sections = vec![];
    for (title, pinned) in [("Pinned", true), ("All Chats", false)] {
        let mut rows = vec![];
        for chat in array(&screen["chats"]).iter().filter(|c| (c["pinned"] == true) == pinned) {
            let known = brief(chat);
            let mut actions = vec![view.action("Show Messages", "push", messages_of(&known))];
            if chat["write"] == true {
                actions.push(view.action("Send Message", "push", json!({"kind": "send", "chat": known})));
            }
            if let Some(link) = telegram_link(chat) {
                actions.push(view.action("Open in Telegram", "launch", link));
            }
            actions.push(refresh.clone());
            let unread = chat["unread"].as_i64().unwrap_or(0);
            let mark = if unread > 0 { unread.to_string() } else if chat["marked"] == true { "●".into() } else { String::new() };
            let picture = match chat["picture"].as_str() {
                Some(source) => json!({"source": source, "mask": "circle"}),
                None => icon(if chat["kind"] == "Saved" { "star" } else { "person" }, "blue"),
            };
            let last = &chat["last"];
            rows.push(
                Row {
                    id: text(chat, "key"),
                    title: text(chat, "title"),
                    subtitle: &if last.is_object() { line(last) } else { String::new() },
                    icon: picture,
                    accessories: vec![tag(mark, "blue"), note(text(chat, "kind")), note(when(&last["at"]))],
                    keywords: vec![text(chat, "username").to_owned()],
                    actions,
                }
                .build(),
            );
        }
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No Chats", "Chats appear here once you write to someone in Telegram.", &[refresh]));
    }
    Page::new("Chats", kit::list(sections, json!({"searchBarPlaceholder": "Filter chats"})))
}

// ---- Messages ----------------------------------------------------------------------------------

async fn load_messages(client: &Client, screen: &mut Value) -> Result<(), Trouble> {
    if screen["searching"] == true {
        set(screen, "before", Value::Null);
    }
    let peer = content::peer(&screen["chat"]["peer"]).ok_or(Trouble::Strange)?;
    let offset_id = screen["before"].as_i64().and_then(|id| i32::try_from(id).ok()).unwrap_or(0);
    let query = text(screen, "query").trim().to_owned();
    let answer = if query.is_empty() {
        client.ask(&tl::functions::messages::GetHistory { peer, offset_id, offset_date: 0, add_offset: 0, limit: PAGE, max_id: 0, min_id: 0, hash: 0 }).await?
    } else {
        let search = tl::functions::messages::Search {
            peer,
            q: query,
            from_id: None,
            saved_peer_id: None,
            saved_reaction: None,
            top_msg_id: None,
            filter: enums::MessagesFilter::InputMessagesFilterEmpty,
            min_date: 0,
            max_date: 0,
            offset_id,
            add_offset: 0,
            limit: PAGE,
            max_id: 0,
            min_id: 0,
            hash: 0,
        };
        client.ask(&search).await?
    };
    let (rows, last, full) = content::messages(answer, PAGE);
    set(screen, "rows", rows);
    // Service messages are not shown, but they count when looking for older ones.
    set(screen, "older", if full { json!(last) } else { Value::Null });
    Ok(())
}

fn message_actions(message: &Value, screen: &Value, opened: bool, view: &mut View) -> Vec<String> {
    let (id, chat) = (&message["id"], &screen["chat"]);
    let mut ids = vec![];
    if !opened {
        ids.push(view.action("View Message", "view", id.clone()));
    }
    let media = &message["media"];
    if media["file"].is_object() {
        let known = transfer::harmless(&transfer::file_name(media, "0"));
        ids.push(view.action(if known { "Open Attachment" } else { "Save Attachment and Show in Folder" }, "attachment", id.clone()));
    }
    if let Some(link) = message["link"].as_str().or(media["link"].as_str()) {
        ids.push(view.action("Open Link", "open", link));
        ids.push(kit::copy(view, "Copy Link", link, "Link copied"));
    }
    if !text(message, "text").is_empty() {
        ids.push(kit::copy(view, "Copy Message", text(message, "text"), "Message copied"));
    }
    if chat["write"] == true {
        ids.push(view.action("Send Message", "push", json!({"kind": "send", "chat": chat})));
    }
    ids
}

fn facts(message: &Value) -> Vec<(&'static str, String)> {
    let media = &message["media"];
    let size = media["size"].as_f64().filter(|n| *n > 0.0).map(|n| if n < 1_000_000.0 { format!("{:.0} KB", (n / 1000.0).max(1.0)) } else { format!("{:.1} MB", n / 1_000_000.0) });
    let length = media["seconds"].as_f64().filter(|s| *s >= 1.0 && *s < 1e6).map(|s| format!("{}:{:02.0}", (s / 60.0).floor(), (s % 60.0).floor()));
    vec![
        ("From", text(message, "from").to_owned()),
        ("Sent", at(&message["at"]).map(|at| at.format("%-d %b %Y, %H:%M").to_string()).unwrap_or_default()),
        ("Attachment", text(media, "kind").to_owned()),
        ("Name", Some(text(media, "name")).filter(|n| !n.is_empty()).unwrap_or(text(media, "about")).to_owned()),
        ("Size", size.unwrap_or_default()),
        ("Length", length.unwrap_or_default()),
    ]
}

fn day(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        "Today".into()
    } else if Some(date) == today.pred_opt() {
        "Yesterday".into()
    } else {
        date.format("%-d %B %Y").to_string()
    }
}

fn draw_messages(screen: &Value, view: &mut View) -> Page {
    let details = screen["details"] == true;
    let mut extra = vec![view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null)];
    if !screen["older"].is_null() {
        extra.push(view.action("Older Messages", "older", screen["older"].clone()));
    }
    if !screen["before"].is_null() {
        extra.push(view.action("Newest Messages", "newest", Value::Null));
    }
    extra.push(kit::refresh(view));
    let own = screen["chat"]["kind"] == "Saved";
    let today = Local::now().date_naive();
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for message in array(&screen["rows"]) {
        let mut actions = message_actions(message, screen, false, view);
        actions.extend_from_slice(&extra);
        let mut accessories = vec![];
        if !text(message, "text").is_empty() && !details {
            accessories.push(tag(text(&message["media"], "kind"), "secondary"));
        }
        let time = at(&message["at"]);
        accessories.push(note(time.map(|t| t.format("%H:%M").to_string()).unwrap_or_default()));
        let mut item = Row {
            id: &kit::show(&message["id"]),
            title: &line(message),
            subtitle: if own || details { "" } else { text(message, "from") },
            icon: icon(if message["media"].is_object() { "document" } else { "message" }, if message["out"] == true { "blue" } else { "secondary" }),
            accessories,
            keywords: vec![text(message, "from").to_owned()],
            actions,
        }
        .build();
        if details {
            kit::aside(&mut item, &ui::bounded(text(message, "marked"), 3000), &facts(message));
        }
        let title = time.map(|t| day(t.date_naive(), today)).unwrap_or_default();
        match days.last_mut().filter(|(known, _)| *known == title) {
            Some((_, rows)) => rows.push(item),
            None => days.push((title, vec![item])),
        }
    }
    let mut sections: Vec<Value> = days.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect();
    let shown = !sections.is_empty();
    if !shown {
        let hint = if text(screen, "query").trim().is_empty() { "There is nothing in this chat yet." } else { "No message contains these words." };
        let mut actions = extra.clone();
        if screen["chat"]["write"] == true {
            actions.insert(0, view.action("Send Message", "push", json!({"kind": "send", "chat": screen["chat"]})));
        }
        sections.push(ui::empty("List.EmptyView", "No Messages", hint, &actions));
    }
    let props = json!({
        "searchBarPlaceholder": "Search messages", "__hasServerSearch": true, "filtering": false,
        "searchText": screen["query"], "isShowingDetail": details && shown,
    });
    Page::new(text(&screen["chat"], "title"), kit::list(sections, props))
}

/// The picture of a message. Without it the message is still worth showing.
async fn load_picture(client: &Arc<Client>, screen: &mut Value) {
    let media = &screen["rows"][0]["media"];
    let file = if media["preview"].is_object() { &media["preview"] } else if matches!(text(media, "kind"), "Image" | "Sticker") { &media["file"] } else { return };
    let (picture, problem) = match transfer::picture(client, file).await {
        Ok(picture) => (json!(picture), Value::Null),
        Err(fault) => (Value::Null, json!(fault.message)),
    };
    set(screen, "picture", picture);
    set(screen, "problem", problem);
}

fn draw_message(screen: &Value, view: &mut View) -> Page {
    let message = &screen["rows"][0];
    let mut actions = message_actions(message, screen, true, view);
    actions.push(kit::refresh(view));
    let mut markdown = String::new();
    if let Some(picture) = screen["picture"].as_str() {
        markdown.push_str(&format!("![Picture]({picture})\n\n"));
    }
    if let Some(problem) = screen["problem"].as_str() {
        markdown.push_str(&format!("*{}*\n\n", ui::escape_markdown(problem)));
    }
    let body = text(message, "marked");
    markdown.push_str(&if body.trim().is_empty() { ui::escape_markdown(&line(message)) } else { body.to_owned() });
    Page::new(text(&screen["chat"], "title"), kit::detail(&markdown, &facts(message), actions))
}

// ---- Sending -----------------------------------------------------------------------------------

/// New fields after each message, so that what was just sent does not stay in the form.
fn fields(screen: &Value) -> (String, String) {
    let round = screen["round"].as_u64().unwrap_or(0);
    (format!("message-{round}"), format!("files-{round}"))
}

fn draw_send(screen: &Value, view: &mut View) -> Page {
    let (message, files) = fields(screen);
    let mut form = vec![];
    let fixed = &screen["chat"];
    if fixed.is_object() {
        form.push(kit::describe("To", text(fixed, "title")));
    } else {
        let options: Vec<Value> = array(&screen["chats"]).iter().filter(|c| c["write"] == true).map(|c| json!([c["key"], c["title"]])).collect();
        if options.is_empty() {
            return Page::new("Send Message", kit::detail("# No Chats\n\nWrite to someone in Telegram first.", &[], vec![kit::refresh(view)]));
        }
        let first = options[0][0].clone();
        form.push(kit::field("Dropdown", "chat", "Chat", screen, first, json!({"options": options, "required": true})));
    }
    form.push(kit::field("TextArea", &message, "Message", screen, json!(""), json!({"placeholder": "Write a message, or a caption for the files"})));
    form.push(kit::field("FilePicker", &files, "Files", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseDirectories": false, "canChooseFiles": true})));
    let title = if fixed["kind"] == "Saved" { "Save to Saved Messages" } else { "Send Message" };
    let mut actions = vec![view.submit(if fixed["kind"] == "Saved" { "Save" } else { "Send" }, "send", Value::Null)];
    if fixed.is_null() {
        actions.push(kit::refresh(view));
    }
    Page::new(title, kit::form(form, actions))
}

/// One thing to send: the text, or a file with the text of its caption.
async fn deliver(client: &Client, peer: &enums::InputPeer, body: String, media: Option<enums::InputMedia>) -> Result<(), Fault> {
    let (peer, random_id) = (peer.clone(), transfer::random_id()?);
    let answer = match media {
        None => {
            let request = tl::functions::messages::SendMessage {
                no_webpage: false,
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: None,
                message: body,
                random_id,
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
                rich_message: None,
            };
            client.ask(&request).await
        }
        Some(media) => {
            let request = tl::functions::messages::SendMedia {
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: None,
                media,
                message: body,
                random_id,
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            };
            client.ask(&request).await
        }
    };
    match answer {
        Ok(_) => Ok(()),
        // The first try arrived and only its answer was lost.
        Err(trouble) if trouble.is("RANDOM_ID_DUPLICATE") => Ok(()),
        Err(Trouble::Offline) => Err(Fault::titled("No Answer", "The connection was lost. Look into the chat before you send this again.")),
        // It was accepted; only the news about it could not be read.
        Err(Trouble::Strange) => Err(Fault::titled("Unclear Answer", "Telegram answered in an unknown way. Look into the chat before you send this again.")),
        Err(trouble) => Err(trouble.into()),
    }
}

impl Telegram<'_> {
    async fn send(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let until = Instant::now() + transfer::TIME;
        let (message_field, files_field) = fields(screen);
        let values = &payload["formValues"];
        let chat = if screen["chat"].is_object() {
            screen["chat"].clone()
        } else {
            let known = array(&screen["chats"]).iter().find(|c| c["key"] == values["chat"] && c["write"] == true);
            match known {
                Some(chat) => brief(chat),
                None => return Err(kit::invalid(screen, payload, &[("chat", "Choose a chat".into())])),
            }
        };
        let body = text(values, &message_field).replace("\r\n", "\n").trim().to_owned();
        let paths: Vec<String> = array(&values[&files_field]).iter().filter_map(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned).collect();
        // Telegram counts UTF-16 units.
        let (length, most) = (body.encode_utf16().count(), if paths.is_empty() { LONGEST_MESSAGE } else { LONGEST_CAPTION });
        let mut errors = vec![];
        if body.is_empty() && paths.is_empty() {
            errors.push((message_field.as_str(), "Write a message or choose a file".to_owned()));
        } else if length > most {
            errors.push((message_field.as_str(), format!("{} characters too long: the limit is {most}{}", length - most, if paths.is_empty() { "" } else { " with files" })));
        }
        if paths.len() > MOST_FILES {
            errors.push((files_field.as_str(), format!("Choose at most {MOST_FILES} files")));
        }
        let mut files = vec![];
        for path in paths.iter().take(MOST_FILES) {
            match transfer::inspect(path).await {
                Ok(file) => files.push(file),
                Err(problem) => {
                    errors.push((files_field.as_str(), problem));
                    break;
                }
            }
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let peer = content::peer(&chat["peer"]).ok_or("This chat cannot be written to.")?;
        let own = chat["kind"] == "Saved";
        if !own {
            let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
            let shown = [body.clone(), if names.is_empty() { String::new() } else { format!("Files: {}", names.join(", ")) }];
            let shown: Vec<String> = shown.into_iter().filter(|s| !s.is_empty()).collect();
            if !kit::confirm(ctx, &format!("Send to {}?", text(&chat, "title")), &shown.join("\n\n"), "Send").await? {
                return Ok(After::Stay);
            }
        }
        let client = self.client(ctx).await?;
        if files.is_empty() {
            deliver(&client, &peer, body, None).await?;
        } else {
            // Everything is uploaded before the first message goes out.
            let mut ready = vec![];
            for file in &files {
                ready.push(transfer::upload(&client, file, until).await?);
            }
            let (total, mut caption) = (ready.len(), Some(body));
            for (sent, media) in ready.into_iter().enumerate() {
                if let Err(fault) = deliver(&client, &peer, caption.take().unwrap_or_default(), Some(media)).await {
                    if sent == 0 {
                        return Err(fault);
                    }
                    let names: Vec<&str> = files.iter().take(sent).map(|f| f.name.as_str()).collect();
                    return Err(Fault::titled(&format!("Sent {sent} of {total} Files"), format!("Already sent: {}. {}", names.join(", "), fault.message)));
                }
            }
        }
        let round = screen["round"].as_u64().unwrap_or(0) + 1;
        let same = values["chat"].clone();
        set(screen, "round", round);
        set(screen, "values", json!({"chat": same}));
        Ok(After::Said(if own { "Saved" } else { "Sent" }.into(), text(&chat, "title").to_owned()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Telegram { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_put_into_one_line() {
        assert_eq!(line(&json!({"text": "а\nб", "media": {"kind": "Photo"}})), "а б");
        assert_eq!(line(&json!({"text": "", "media": {"kind": "File", "name": "a.pdf"}})), "File: a.pdf");
        assert_eq!(line(&json!({"note": "Service message"})), "Service message");
        assert_eq!(line(&Value::Null), "Message without text");
    }

    #[test]
    fn days_have_names() {
        let date = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        assert_eq!([2, 1].map(|d| day(date(d), date(2))), ["Today", "Yesterday"]);
        assert_eq!(day(NaiveDate::from_ymd_opt(2026, 2, 28).unwrap(), date(2)), "28 February 2026");
        assert_eq!((when(&Value::Null), when(&json!(0)), when(&json!(i64::MAX))), (String::new(), String::new(), String::new()));
    }

    #[test]
    fn only_plain_names_become_addresses() {
        assert_eq!(telegram_link(&json!({"username": "a_1"})).as_deref(), Some("tg://resolve?domain=a_1"));
        assert!(telegram_link(&json!({"username": "a&b"})).is_none() && telegram_link(&json!({})).is_none());
    }

    #[test]
    fn sizes_and_lengths_are_readable() {
        let rows = facts(&json!({"from": "Я", "at": 0, "media": {"kind": "Audio", "size": 2_500_000, "seconds": 125.7}}));
        assert!(rows.contains(&("Size", "2.5 MB".into())) && rows.contains(&("Length", "2:05".into())));
    }
}
