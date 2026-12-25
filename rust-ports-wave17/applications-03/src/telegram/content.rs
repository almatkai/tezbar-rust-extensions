//! Chats and messages as short records for the screens.
use super::client::person;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use grammers_tl_types::{self as tl, enums};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_port_kit::{ui::{self, escape_markdown}, web};

/// Every people, group and channel record of an answer, by the key used for it here.
pub struct Names(HashMap<String, Value>);

fn key(peer: &enums::Peer) -> String {
    match peer {
        enums::Peer::User(p) => format!("user:{}", p.user_id),
        enums::Peer::Chat(p) => format!("chat:{}", p.chat_id),
        enums::Peer::Channel(p) => format!("channel:{}", p.channel_id),
    }
}

/// The same start of every small preview, which Telegram leaves out. Bytes 164 and 166 are the
/// height and the width.
const PREVIEW_START: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDACgcHiMeGSgjISMtKygwPGRBPDc3PHtYXUlkkYCZlo+AjIqgtObDoKrarYqMyP/L2u71////m8H////6/+b9//j/2wBDASstLTw1PHZBQXb4pYyl+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj4+Pj/wAARCAAAAAADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwA=";

/// The tiny picture that comes with a profile, as an image address.
fn preview(short: Option<&Vec<u8>>) -> Value {
    let Some([1, height, width, rest @ ..]) = short.map(Vec::as_slice).filter(|s| s.len() < 4000) else { return Value::Null };
    let Ok(mut image) = BASE64.decode(PREVIEW_START) else { return Value::Null };
    if let Some(place) = image.get_mut(164) {
        *place = *height;
    }
    if let Some(place) = image.get_mut(166) {
        *place = *width;
    }
    image.extend_from_slice(rest);
    image.extend_from_slice(&[0xff, 0xd9]);
    json!(format!("data:image/jpeg;base64,{}", BASE64.encode(image)))
}

fn chat_photo(photo: &enums::ChatPhoto) -> Value {
    match photo {
        enums::ChatPhoto::Photo(photo) => preview(photo.stripped_thumb.as_ref()),
        enums::ChatPhoto::Empty => Value::Null,
    }
}

impl Names {
    pub fn new(users: &[enums::User], chats: &[enums::Chat]) -> Self {
        let mut known = HashMap::new();
        for user in users {
            let enums::User::User(user) = user else { continue };
            let name = person(user.first_name.as_deref(), user.last_name.as_deref());
            let title = match (user.is_self, user.deleted, name.as_str()) {
                (true, ..) => "Saved Messages".to_owned(),
                (_, true, _) => "Deleted Account".into(),
                (.., "") => user.username.clone().unwrap_or_else(|| "Unknown User".into()),
                _ => name.clone(),
            };
            let picture = match &user.photo {
                Some(enums::UserProfilePhoto::Photo(photo)) => preview(photo.stripped_thumb.as_ref()),
                _ => Value::Null,
            };
            known.insert(format!("user:{}", user.id), json!({
                "peer": if user.is_self { json!({"kind": "self"}) } else { json!({"kind": "user", "id": user.id, "hash": user.access_hash}) },
                "title": title, "sender": if name.is_empty() { title.clone() } else { name }, "username": user.username,
                "kind": if user.is_self { "Saved" } else if user.bot { "Bot" } else { "Private" },
                "picture": picture, "write": !user.deleted,
            }));
        }
        for chat in chats {
            let (id, entry) = match chat {
                enums::Chat::Chat(chat) => (format!("chat:{}", chat.id), json!({
                    "peer": {"kind": "chat", "id": chat.id}, "title": chat.title, "kind": "Group",
                    "picture": chat_photo(&chat.photo), "write": !chat.left && !chat.deactivated,
                })),
                enums::Chat::Channel(chat) => (format!("channel:{}", chat.id), json!({
                    "peer": {"kind": "channel", "id": chat.id, "hash": chat.access_hash}, "title": chat.title, "username": chat.username,
                    "kind": if chat.broadcast { "Channel" } else { "Group" }, "picture": chat_photo(&chat.photo),
                    "write": !chat.left && (!chat.broadcast || chat.creator || chat.admin_rights.is_some()),
                })),
                enums::Chat::Forbidden(chat) => (format!("chat:{}", chat.id), json!({"title": chat.title, "kind": "Group", "write": false})),
                enums::Chat::ChannelForbidden(chat) => (format!("channel:{}", chat.id), json!({"title": chat.title, "kind": "Channel", "write": false})),
                // A community only groups chats; it has no messages of its own.
                enums::Chat::Empty(_) | enums::Chat::Community(_) | enums::Chat::CommunityForbidden(_) => continue,
            };
            known.insert(id, entry);
        }
        Self(known)
    }

    fn get(&self, peer: &enums::Peer) -> &Value {
        self.0.get(&key(peer)).unwrap_or(&Value::Null)
    }

    /// Who wrote a message, in a list of messages.
    fn sender(&self, peer: &enums::Peer) -> String {
        let known = self.get(peer);
        let name = known["sender"].as_str().or(known["title"].as_str()).unwrap_or("Unknown User");
        ui::clean_line(name, 300)
    }
}

/// The address of a chat in requests.
pub fn peer(record: &Value) -> Option<enums::InputPeer> {
    let (id, hash) = (record["id"].as_i64(), record["hash"].as_i64().unwrap_or(0));
    Some(match record["kind"].as_str()? {
        "self" => enums::InputPeer::PeerSelf,
        "user" => tl::types::InputPeerUser { user_id: id?, access_hash: hash }.into(),
        "chat" => tl::types::InputPeerChat { chat_id: id? }.into(),
        "channel" => tl::types::InputPeerChannel { channel_id: id?, access_hash: hash }.into(),
        _ => return None,
    })
}

pub fn chats(answer: enums::messages::Dialogs) -> Vec<Value> {
    let (dialogs, messages, chats, users) = match answer {
        enums::messages::Dialogs::Dialogs(all) => (all.dialogs, all.messages, all.chats, all.users),
        enums::messages::Dialogs::Slice(all) => (all.dialogs, all.messages, all.chats, all.users),
        enums::messages::Dialogs::NotModified(_) => return vec![],
    };
    let names = Names::new(&users, &chats);
    let mut last: HashMap<(String, i32), Value> = messages
        .iter()
        .filter_map(|m| match m {
            enums::Message::Message(m) => Some(((key(&m.peer_id), m.id), message(m, &names))),
            enums::Message::Service(m) => Some(((key(&m.peer_id), m.id), json!({"at": m.date, "text": "", "note": "Service message"}))),
            enums::Message::Empty(_) => None,
        })
        .collect();
    let mut found = vec![];
    for dialog in &dialogs {
        let enums::Dialog::Dialog(dialog) = dialog else { continue };
        let (id, known) = (key(&dialog.peer), names.get(&dialog.peer));
        // A chat without an address can be neither read nor written to.
        if peer(&known["peer"]).is_none() {
            continue;
        }
        let newest = last.remove(&(id.clone(), dialog.top_message)).unwrap_or_default();
        found.push(json!({
            "key": id, "peer": known["peer"], "title": ui::clean_line(known["title"].as_str().unwrap_or_default(), 300), "username": known["username"],
            "kind": known["kind"], "picture": known["picture"], "write": known["write"],
            "pinned": dialog.pinned, "unread": dialog.unread_count.max(0), "marked": dialog.unread_mark, "last": newest,
        }));
    }
    found.sort_by_key(|chat| std::cmp::Reverse((chat["pinned"] == true, chat["last"]["at"].as_i64().unwrap_or(0))));
    found
}

/// The messages of one page, the number of the last one of any kind, and whether there may be more.
pub fn messages(answer: enums::messages::Messages, page: i32) -> (Vec<Value>, i32, bool) {
    let (messages, chats, users) = match answer {
        enums::messages::Messages::Messages(all) => (all.messages, all.chats, all.users),
        enums::messages::Messages::Slice(all) => (all.messages, all.chats, all.users),
        enums::messages::Messages::ChannelMessages(all) => (all.messages, all.chats, all.users),
        enums::messages::Messages::NotModified(_) => return (vec![], 0, false),
    };
    let names = Names::new(&users, &chats);
    let last = messages.iter().map(enums::Message::id).min().unwrap_or(0);
    let full = i32::try_from(messages.len()).is_ok_and(|count| count >= page);
    let shown = messages.iter().filter_map(|m| if let enums::Message::Message(m) = m { Some(message(m, &names)) } else { None });
    (shown.collect(), last, full && last > 1)
}

fn message(raw: &tl::types::Message, names: &Names) -> Value {
    let entities = raw.entities.as_deref().unwrap_or_default();
    let (mut plain, mut marked) = (raw.message.clone(), formatted(&raw.message, entities));
    if let Some(enums::RichMessage::Message(rich)) = raw.rich_message.as_ref().filter(|_| raw.message.is_empty()) {
        plain = Writer { marks: false }.blocks(&rich.blocks, 0);
        marked = Writer { marks: true }.blocks(&rich.blocks, 0);
    }
    let sender = names.sender(raw.from_id.as_ref().unwrap_or(&raw.peer_id));
    json!({
        "id": raw.id, "at": raw.date, "out": raw.out, "from": if raw.out && !raw.post { "You".to_owned() } else { sender },
        "text": ui::bounded(plain.trim(), 20_000), "marked": ui::bounded(&marked, 40_000),
        "media": raw.media.as_ref().and_then(media), "link": first_link(&raw.message, entities),
    })
}

/// The first web address of a message.
fn first_link(raw: &str, entities: &[enums::MessageEntity]) -> Value {
    let hidden = entities.iter().find_map(|e| if let enums::MessageEntity::TextUrl(e) = e { web::safe_link(&e.url) } else { None });
    let written = raw.split_whitespace().filter(|w| w.contains("://")).find_map(|word| {
        let word = word.trim_matches(['(', ')', '<', '>', '"', '\'', ',', ';', '!', '«', '»']);
        web::safe_link(word.trim_end_matches(['.', '?', ':']))
    });
    json!(written.or(hidden))
}

// ---- Attachments -------------------------------------------------------------------------------

/// The largest size of a picture that is at most `limit` pixels wide or high.
fn size(sizes: &[enums::PhotoSize], limit: i32) -> Option<(String, i64)> {
    sizes
        .iter()
        .filter_map(|size| match size {
            enums::PhotoSize::Size(s) => Some((s.w.max(s.h), s.r#type.clone(), i64::from(s.size))),
            enums::PhotoSize::Progressive(s) => Some((s.w.max(s.h), s.r#type.clone(), i64::from(s.sizes.iter().copied().max().unwrap_or(0)))),
            _ => None,
        })
        .filter(|(side, ..)| *side <= limit)
        .max_by_key(|(side, ..)| *side)
        .map(|(_, name, bytes)| (name, bytes))
}

fn document(raw: &tl::types::Document) -> Value {
    let (mut kind, mut name, mut length) = ("File", String::new(), 0.0);
    for attribute in &raw.attributes {
        match attribute {
            enums::DocumentAttribute::Filename(a) => name = ui::clean_line(&a.file_name, 200),
            enums::DocumentAttribute::Animated => kind = "GIF",
            enums::DocumentAttribute::Sticker(_) => kind = "Sticker",
            enums::DocumentAttribute::Video(a) => {
                length = a.duration;
                if kind == "File" {
                    kind = "Video";
                }
            }
            enums::DocumentAttribute::Audio(a) => {
                length = f64::from(a.duration);
                kind = if a.voice { "Voice Message" } else { "Audio" };
            }
            _ => {}
        }
    }
    if kind == "File" && raw.mime_type.starts_with("image/") {
        kind = "Image";
    }
    json!({
        "kind": kind, "name": name, "mime": ui::clean_line(&raw.mime_type, 100), "size": raw.size, "seconds": length,
        "file": {"of": "document", "id": raw.id, "hash": raw.access_hash, "reference": BASE64.encode(&raw.file_reference), "server": raw.dc_id, "part": ""},
    })
}

fn place(geo: &enums::GeoPoint) -> Option<String> {
    let enums::GeoPoint::Point(at) = geo else { return None };
    Some(format!("https://www.openstreetmap.org/?mlat={:.6}&mlon={:.6}#map=16/{:.6}/{:.6}", at.lat, at.long, at.lat, at.long))
}

fn media(raw: &enums::MessageMedia) -> Option<Value> {
    use enums::MessageMedia as M;
    let plain = |kind: &str, about: &str| Some(json!({"kind": kind, "about": ui::clean_line(about, 500)}));
    match raw {
        M::Photo(photo) => {
            let Some(enums::Photo::Photo(photo)) = &photo.photo else { return plain("Photo", "") };
            let file = |part: String| json!({"of": "photo", "id": photo.id, "hash": photo.access_hash, "reference": BASE64.encode(&photo.file_reference), "server": photo.dc_id, "part": part});
            let (part, bytes) = size(&photo.sizes, i32::MAX)?;
            let small = size(&photo.sizes, 800).map(|(part, _)| file(part));
            Some(json!({"kind": "Photo", "name": "", "mime": "image/jpeg", "size": bytes, "file": file(part), "preview": small}))
        }
        M::Document(found) => match &found.document {
            Some(enums::Document::Document(found)) => Some(document(found)),
            _ => plain("File", ""),
        },
        M::WebPage(page) => match &page.webpage {
            enums::WebPage::Page(page) => Some(json!({
                "kind": "Link", "about": ui::clean_line(page.title.as_deref().or(page.site_name.as_deref()).unwrap_or(&page.display_url), 500),
                "link": web::safe_link(&page.url),
            })),
            _ => None,
        },
        M::Geo(at) => Some(json!({"kind": "Location", "about": "", "link": place(&at.geo)})),
        M::GeoLive(at) => Some(json!({"kind": "Live Location", "about": "", "link": place(&at.geo)})),
        M::Venue(at) => Some(json!({"kind": "Location", "about": ui::clean_line(&format!("{} {}", at.title, at.address), 500), "link": place(&at.geo)})),
        M::Contact(who) => plain("Contact", &format!("{} {}", person(Some(&who.first_name), Some(&who.last_name)), who.phone_number)),
        M::Poll(poll) => {
            let (enums::Poll::Poll(poll),) = (&poll.poll,);
            let enums::TextWithEntities::Entities(question) = &poll.question;
            plain("Poll", &question.text)
        }
        M::Dice(dice) => plain("Dice", &format!("{} {}", dice.emoticon, dice.value)),
        M::Game(_) => plain("Game", ""),
        M::Invoice(invoice) => plain("Invoice", &invoice.title),
        M::Story(_) => plain("Story", ""),
        M::Empty => None,
        _ => plain("Attachment", "Open Telegram to see it."),
    }
}

// ---- Text with formatting ----------------------------------------------------------------------

/// The marks around a formatted part of a message.
fn mark(entity: &enums::MessageEntity) -> Option<(i32, i32, &'static str, String)> {
    use enums::MessageEntity as E;
    let same = |offset, length, mark: &'static str| Some((offset, length, mark, mark.to_owned()));
    match entity {
        E::Bold(e) => same(e.offset, e.length, "**"),
        E::Italic(e) => same(e.offset, e.length, "*"),
        E::Strike(e) => same(e.offset, e.length, "~~"),
        E::Code(e) => same(e.offset, e.length, "`"),
        E::Pre(e) => same(e.offset, e.length, "```"),
        E::TextUrl(e) => {
            let link = web::safe_link(&e.url)?.replace('(', "%28").replace(')', "%29");
            Some((e.offset, e.length, "[", format!("]({link})")))
        }
        _ => None,
    }
}

/// Markdown for a message. Telegram counts positions in UTF-16 units; wrong ones are ignored.
fn formatted(raw: &str, entities: &[enums::MessageEntity]) -> String {
    let total = raw.encode_utf16().count();
    let mut spans: Vec<(usize, usize, &str, String)> = entities
        .iter()
        .take(500)
        .filter_map(|entity| {
            let (offset, length, open, close) = mark(entity)?;
            let start = usize::try_from(offset).ok()?;
            let end = start.checked_add(usize::try_from(length).ok()?)?;
            (end > start && end <= total).then_some((start, end, open, close))
        })
        .collect();
    // Longer parts open first and close last.
    spans.sort_by_key(|(start, end, ..)| (*start, std::cmp::Reverse(*end)));
    let (mut out, mut at, mut open): (String, usize, Vec<(usize, &str, &str)>) = (String::new(), 0, vec![]);
    let mut waiting = spans.iter().peekable();
    let code = |open: &[(usize, &str, &str)]| open.iter().any(|(_, mark, _)| mark.starts_with('`'));
    for letter in raw.chars().map(Some).chain([None]) {
        while let Some((_, mark, close)) = open.last().copied().filter(|(end, ..)| *end <= at) {
            open.pop();
            out.push_str(if mark == "```" { "\n```\n" } else { close });
        }
        while let Some((_, end, mark, close)) = waiting.next_if(|(start, ..)| *start <= at) {
            // Parts that overlap without nesting, and anything inside code, stay plain.
            let nested = open.last().is_none_or(|(outer, ..)| end <= outer);
            if nested && !code(&open) && *end > at {
                out.push_str(if *mark == "```" { "\n```\n" } else { mark });
                open.push((*end, *mark, close.as_str()));
            }
        }
        let Some(letter) = letter else { break };
        at += letter.len_utf16();
        match letter {
            '`' if code(&open) => out.push('\''),
            letter if code(&open) => out.push(letter),
            '\n' => out.push_str("  \n"),
            letter => out.push_str(&escape_markdown(letter.encode_utf8(&mut [0; 4]))),
        }
    }
    out
}

/// Long formatted messages come as a tree of blocks instead of text with positions.
struct Writer {
    marks: bool,
}

impl Writer {
    fn plain(&self, text: &str) -> String {
        if self.marks { escape_markdown(text) } else { text.to_owned() }
    }

    fn wrap(&self, mark: &str, inner: &enums::RichText, depth: usize) -> String {
        let inner = self.text(inner, depth);
        if self.marks && !inner.trim().is_empty() { format!("{mark}{inner}{mark}") } else { inner }
    }

    fn text(&self, raw: &enums::RichText, depth: usize) -> String {
        use enums::RichText as T;
        if depth > 40 {
            return String::new();
        }
        let next = depth + 1;
        match raw {
            T::TextEmpty | T::TextImage(_) => String::new(),
            T::TextPlain(t) => self.plain(&t.text),
            T::TextBold(t) => self.wrap("**", &t.text, next),
            T::TextItalic(t) => self.wrap("*", &t.text, next),
            T::TextStrike(t) => self.wrap("~~", &t.text, next),
            T::TextFixed(t) => {
                let inner = Self { marks: false }.text(&t.text, next);
                if self.marks { format!("`{}`", inner.replace('`', "'")) } else { inner }
            }
            T::TextUrl(t) => {
                let inner = self.text(&t.text, next);
                match web::safe_link(&t.url).filter(|_| self.marks) {
                    Some(link) => format!("[{inner}]({})", link.replace('(', "%28").replace(')', "%29")),
                    None => inner,
                }
            }
            T::TextConcat(t) => t.texts.iter().map(|part| self.text(part, next)).collect(),
            T::TextMath(t) => self.plain(&t.source),
            T::TextCustomEmoji(t) => self.plain(&t.alt),
            T::TextUnderline(t) => self.text(&t.text, next),
            T::TextEmail(t) => self.text(&t.text, next),
            T::TextSubscript(t) => self.text(&t.text, next),
            T::TextSuperscript(t) => self.text(&t.text, next),
            T::TextMarked(t) => self.text(&t.text, next),
            T::TextPhone(t) => self.text(&t.text, next),
            T::TextAnchor(t) => self.text(&t.text, next),
            T::TextSpoiler(t) => self.text(&t.text, next),
            T::TextMention(t) => self.text(&t.text, next),
            T::TextHashtag(t) => self.text(&t.text, next),
            T::TextBotCommand(t) => self.text(&t.text, next),
            T::TextCashtag(t) => self.text(&t.text, next),
            T::TextAutoUrl(t) => self.text(&t.text, next),
            T::TextAutoEmail(t) => self.text(&t.text, next),
            T::TextAutoPhone(t) => self.text(&t.text, next),
            T::TextBankCard(t) => self.text(&t.text, next),
            T::TextMentionName(t) => self.text(&t.text, next),
            T::TextDate(t) => self.text(&t.text, next),
            T::TextDiff(t) => self.text(&t.text, next),
            T::TextButton(t) => self.text(&t.text, next),
            T::TextTonAddress(t) => self.text(&t.text, next),
        }
    }

    fn head(&self, level: usize, raw: &enums::RichText) -> String {
        let inner = self.text(raw, 0);
        if self.marks { format!("{} {inner}", "#".repeat(level)) } else { inner }
    }

    fn quote(&self, inner: &str) -> String {
        if self.marks { inner.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n") } else { inner.to_owned() }
    }

    fn item(&self, bullet: &str, inner: &str) -> String {
        // Further lines belong to the same entry.
        format!("{bullet} {}", inner.replace('\n', "\n   "))
    }

    fn caption(&self, name: &str, caption: &enums::PageCaption) -> String {
        let enums::PageCaption::Caption(caption) = caption;
        format!("[{name}] {}", self.text(&caption.text, 0)).trim().replace('[', if self.marks { "\\[" } else { "[" }).replacen(']', if self.marks { "\\]" } else { "]" }, 1)
    }

    fn blocks(&self, blocks: &[enums::PageBlock], depth: usize) -> String {
        let parts: Vec<String> = blocks.iter().take(2000).map(|block| self.block(block, depth)).filter(|s| !s.trim().is_empty()).collect();
        parts.join("\n\n")
    }

    fn block(&self, raw: &enums::PageBlock, depth: usize) -> String {
        use enums::PageBlock as B;
        if depth > 20 {
            return String::new();
        }
        let next = depth + 1;
        match raw {
            B::Title(b) => self.head(1, &b.text),
            B::Heading1(b) => self.head(1, &b.text),
            B::Header(b) => self.head(2, &b.text),
            B::Heading2(b) => self.head(2, &b.text),
            B::Subtitle(b) => self.head(3, &b.text),
            B::Subheader(b) => self.head(3, &b.text),
            B::Heading3(b) => self.head(3, &b.text),
            B::Heading4(b) => self.head(4, &b.text),
            B::Heading5(b) => self.head(5, &b.text),
            B::Heading6(b) => self.head(6, &b.text),
            B::Paragraph(b) => self.text(&b.text, 0),
            B::Footer(b) => self.text(&b.text, 0),
            B::Kicker(b) => self.text(&b.text, 0),
            B::Thinking(b) => self.quote(&self.text(&b.text, 0)),
            B::AuthorDate(b) => self.text(&b.author, 0),
            B::Preformatted(b) => {
                let inner = Self { marks: false }.text(&b.text, 0);
                if self.marks { format!("```\n{}\n```", inner.replace("```", "'''")) } else { inner }
            }
            B::Math(b) => if self.marks { format!("```\n{}\n```", b.source.replace("```", "'''")) } else { b.source.clone() },
            B::Divider => if self.marks { "---".into() } else { String::new() },
            B::Blockquote(b) => self.quote(&self.text(&b.text, 0)),
            B::Pullquote(b) => self.quote(&self.text(&b.text, 0)),
            B::BlockquoteBlocks(b) => self.quote(&self.blocks(&b.blocks, next)),
            B::List(b) => {
                let entries: Vec<String> = b.items.iter().map(|item| match item {
                    enums::PageListItem::Text(i) => self.item(tick(i.checkbox, i.checked), &self.text(&i.text, 0)),
                    enums::PageListItem::Blocks(i) => self.item(tick(i.checkbox, i.checked), &self.blocks(&i.blocks, next)),
                }).collect();
                entries.join("\n")
            }
            B::OrderedList(b) => {
                let entries: Vec<String> = b.items.iter().zip(1..).map(|(item, number)| {
                    let bullet = format!("{number}.");
                    match item {
                        enums::PageListOrderedItem::Text(i) => self.item(&bullet, &self.text(&i.text, 0)),
                        enums::PageListOrderedItem::Blocks(i) => self.item(&bullet, &self.blocks(&i.blocks, next)),
                    }
                }).collect();
                entries.join("\n")
            }
            B::Details(b) => format!("{}\n\n{}", self.wrap("**", &b.title, 0), self.blocks(&b.blocks, next)),
            B::Table(b) => {
                let rows: Vec<String> = b.rows.iter().map(|enums::PageTableRow::Row(row)| {
                    let cells: Vec<String> = row.cells.iter().map(|enums::PageTableCell::Cell(cell)| cell.text.as_ref().map(|t| self.text(t, 0)).unwrap_or_default()).collect();
                    cells.join(" · ")
                }).collect();
                rows.join(if self.marks { "  \n" } else { "\n" })
            }
            B::Photo(b) => self.caption("Photo", &b.caption),
            B::Video(b) => self.caption("Video", &b.caption),
            B::Audio(b) => self.caption("Audio", &b.caption),
            B::Document(b) => self.caption("File", &b.caption),
            B::Map(b) => self.caption("Map", &b.caption),
            B::Embed(b) => self.caption("Embedded page", &b.caption),
            B::EmbedPost(b) => self.blocks(&b.blocks, next),
            B::Collage(b) => self.blocks(&b.items, next),
            B::Slideshow(b) => self.blocks(&b.items, next),
            B::Cover(b) => self.block(&b.cover, next),
            B::RelatedArticles(b) => self.text(&b.title, 0),
            B::Unsupported | B::Anchor(_) | B::Channel(_) | B::ButtonRow(_) | B::InputPageBlockMap(_) => String::new(),
        }
    }
}

fn tick(checkbox: bool, checked: bool) -> &'static str {
    match (checkbox, checked) {
        (true, true) => "- ☑",
        (true, false) => "- ☐",
        _ => "-",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tl::types::*;

    #[test]
    fn positions_count_utf16_units() {
        let bold = MessageEntityBold { offset: 3, length: 3 }.into();
        assert_eq!(formatted("🎉 мир!", &[bold]), "🎉 **мир**\\!");
        let nested = [MessageEntityItalic { offset: 2, length: 1 }.into(), MessageEntityBold { offset: 0, length: 4 }.into()];
        assert_eq!(formatted("ab*d", &nested), "**ab*\\**d**");
        let code = [MessageEntityCode { offset: 0, length: 3 }.into(), MessageEntityBold { offset: 0, length: 1 }.into()];
        assert_eq!(formatted("a*`", &code), "`a*'`");
        for (offset, length) in [(-1, 2), (0, 99), (2, i32::MAX), (1, 0), (i32::MAX, i32::MAX)] {
            assert_eq!(formatted("abc", &[MessageEntityBold { offset, length }.into()]), "abc");
        }
        let cut = MessageEntityBold { offset: 1, length: 1 }.into();
        assert_eq!(formatted("🎉", &[cut]).matches("🎉").count(), 1);
    }

    #[test]
    fn links_are_found_and_made_safe() {
        let hidden = |url: &str| vec![MessageEntityTextUrl { offset: 0, length: 4, url: url.into() }.into()];
        assert_eq!(formatted("here", &hidden("https://a.example/(x)")), "[here](https://a.example/%28x%29)");
        assert_eq!(formatted("here", &hidden("javascript:alert(1)")), "here");
        assert_eq!(first_link("Смотри (https://a.example/x), да", &[]), "https://a.example/x");
        assert_eq!(first_link("here", &hidden("https://b.example/")), "https://b.example/");
        assert_eq!(first_link("нет", &[]), Value::Null);
    }

    #[test]
    fn small_pictures_get_their_beginning_back() {
        let picture = preview(Some(&vec![1, 40, 30, 9, 9]));
        let bytes = BASE64.decode(picture.as_str().unwrap().rsplit(',').next().unwrap()).unwrap();
        assert_eq!((bytes[0], bytes[164], bytes[166], bytes.len()), (0xff, 40, 30, 623 + 4));
        for bad in [vec![], vec![1, 2], vec![2, 1, 1, 1], vec![1; 5000]] {
            assert!(preview(Some(&bad)).is_null());
        }
    }

    #[test]
    fn a_block_message_becomes_text() {
        let plain = |text: &str| enums::RichText::from(TextPlain { text: text.into() });
        let blocks = [
            PageBlockHeading1 { text: plain("Заголовок") }.into(),
            PageBlockParagraph { text: TextConcat { texts: vec![plain("a*"), TextBold { text: plain("b") }.into()] }.into() }.into(),
            PageBlockList { items: vec![PageListItemText { checkbox: true, checked: true, text: plain("done") }.into()] }.into(),
        ];
        assert_eq!(Writer { marks: false }.blocks(&blocks, 0), "Заголовок\n\na*b\n\n- ☑ done");
        assert_eq!(Writer { marks: true }.blocks(&blocks, 0), "# Заголовок\n\na\\***b**\n\n- ☑ done");
        let mut deep = plain("x");
        for _ in 0..200 {
            deep = TextBold { text: deep }.into();
        }
        assert_eq!(Writer { marks: true }.blocks(&[PageBlockParagraph { text: deep }.into()], 0), "");
    }

    #[test]
    fn a_picture_size_is_chosen() {
        let sizes = [
            PhotoStrippedSize { r#type: "i".into(), bytes: vec![] }.into(),
            tl::types::PhotoSize { r#type: "m".into(), w: 320, h: 200, size: 10 }.into(),
            PhotoSizeProgressive { r#type: "y".into(), w: 1280, h: 800, sizes: vec![5, 90] }.into(),
        ];
        assert_eq!((size(&sizes, i32::MAX), size(&sizes, 800), size(&sizes, 10)), (Some(("y".into(), 90)), Some(("m".into(), 10)), None));
        assert!(peer(&json!({"kind": "user"})).is_none() && peer(&json!(null)).is_none() && peer(&json!({"kind": "self"})).is_some());
    }
}
