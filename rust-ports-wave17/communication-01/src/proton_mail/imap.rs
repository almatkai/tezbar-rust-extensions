//! The part of IMAP4rev1 (RFC 3501, with MOVE and UIDPLUS) that a mail list needs.
use super::net::{reason, within, Server, Trouble, Wire};
use base64::Engine;
use chrono::{DateTime, FixedOffset, Local};
use mail_parser::{AddressList, MessageParser};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

/// Everything in one answer, such as a message with its attachments.
const ANSWER: usize = 80 * 1024 * 1024;
/// How many structures are looked at in one step when searching for attachments.
const SCAN: usize = 100;
const HEADERS: &str = "BODY.PEEK[HEADER.FIELDS (FROM TO CC REPLY-TO SUBJECT DATE MESSAGE-ID REFERENCES X-PM-INTERNAL-ID)]";

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub server: Server,
    pub username: String,
    pub password: String,
}

/// A piece of an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Word(String),
    Text(Vec<u8>),
    List(Vec<Item>),
}

impl Item {
    fn text(&self) -> String {
        match self {
            Self::Word(word) => word.clone(),
            Self::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Self::List(_) => String::new(),
        }
    }

    fn list(&self) -> &[Item] {
        match self {
            Self::List(items) => items,
            _ => &[],
        }
    }

    fn is(&self, word: &str) -> bool {
        matches!(self, Self::Word(known) if known.eq_ignore_ascii_case(word))
    }
}

/// `{12}` at the start: how long the literal is and where it begins.
fn literal(raw: &[u8]) -> Option<(usize, usize)> {
    let end = raw.iter().take(24).position(|byte| *byte == b'}')?;
    let count = std::str::from_utf8(raw.get(1..end)?).ok()?.trim_end_matches('+').parse().ok()?;
    let start = end + if raw.get(end + 1) == Some(&b'\r') { 3 } else { 2 };
    raw.get(start..).filter(|rest| rest.len() >= count).map(|_| (count, start))
}

/// Reads one answer with its literals.
fn parse(raw: &[u8]) -> Vec<Item> {
    let mut open: Vec<Vec<Item>> = vec![vec![]];
    let mut at = 0;
    while at < raw.len() {
        let item = match raw[at] {
            b' ' | b'\r' | b'\n' => {
                at += 1;
                continue;
            }
            b'(' => {
                at += 1;
                open.push(vec![]);
                continue;
            }
            b')' => {
                at += 1;
                if open.len() < 2 {
                    continue;
                }
                Item::List(open.pop().unwrap_or_default())
            }
            b'"' => {
                let mut text = vec![];
                at += 1;
                while at < raw.len() && raw[at] != b'"' {
                    if raw[at] == b'\\' && at + 1 < raw.len() {
                        at += 1;
                    }
                    text.push(raw[at]);
                    at += 1;
                }
                at += 1;
                Item::Text(text)
            }
            first => match literal(&raw[at..]).filter(|_| first == b'{') {
                Some((count, start)) => {
                    let begin = at + start;
                    at = begin + count;
                    Item::Text(raw[begin..at].to_vec())
                }
                None => {
                    // `BODY[HEADER.FIELDS (FROM TO)]` and `[UIDVALIDITY 7]` are one word each.
                    let (begin, mut inside) = (at, false);
                    while at < raw.len() && (inside || !matches!(raw[at], b' ' | b'(' | b')')) && !matches!(raw[at], b'\r' | b'\n') {
                        inside = match raw[at] {
                            b'[' => true,
                            b']' => false,
                            _ => inside,
                        };
                        at += 1;
                    }
                    Item::Word(String::from_utf8_lossy(&raw[begin..at]).into_owned())
                }
            },
        };
        if let Some(list) = open.last_mut() {
            list.push(item);
        }
    }
    while open.len() > 1 {
        let done = open.pop().unwrap_or_default();
        if let Some(list) = open.last_mut() {
            list.push(Item::List(done));
        }
    }
    open.pop().unwrap_or_default()
}

/// The fields of every message in the answers to a FETCH.
fn fetched(answers: &[Vec<Item>]) -> Vec<(u32, HashMap<String, Item>)> {
    let messages = answers.iter().filter(|answer| answer.get(2).is_some_and(|word| word.is("FETCH")));
    let fields = messages.filter_map(|answer| {
        let (pairs, _) = answer.get(3)?.list().as_chunks::<2>();
        let fields: HashMap<String, Item> = pairs
            .iter()
            .map(|[name, value]| {
                let name = name.text().to_ascii_uppercase();
                (if name.starts_with("BODY[") { "BODY[]".into() } else { name }, value.clone())
            })
            .collect();
        Some((fields.get("UID")?.text().parse().ok()?, fields))
    });
    fields.collect()
}

/// Folder names are written in a variant of UTF-7 (RFC 3501, 5.1.3).
fn folder_name(raw: &str) -> String {
    let engine = base64::engine::GeneralPurpose::new(&base64::alphabet::STANDARD, base64::engine::general_purpose::NO_PAD);
    let mut parts = raw.split('&');
    let mut name = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let Some((code, rest)) = part.split_once('-') else {
            name.push('&');
            name.push_str(part);
            continue;
        };
        if code.is_empty() {
            name.push('&');
        } else {
            let bytes = engine.decode(code.replace(',', "/")).unwrap_or_default();
            let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
            name.push_str(&String::from_utf16_lossy(&units));
        }
        name.push_str(rest);
    }
    ui::clean_line(&name, 300)
}

/// Message numbers as `1:3,7`, in pieces that fit into a command line.
fn sets(uids: &[u32]) -> Vec<String> {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut ranges: Vec<(u32, u32)> = vec![];
    for uid in sorted {
        match ranges.last_mut().filter(|range| range.1.checked_add(1) == Some(uid)) {
            Some(range) => range.1 = uid,
            None => ranges.push((uid, uid)),
        }
    }
    let texts: Vec<String> = ranges.into_iter().map(|(from, to)| if from == to { from.to_string() } else { format!("{from}:{to}") }).collect();
    texts.chunks(200).map(|chunk| chunk.join(",")).collect()
}

fn received(item: Option<&Item>) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_str(item?.text().trim(), "%d-%b-%Y %H:%M:%S %z").ok()
}

/// Whether a part of the message is meant to be saved. That is a list like `("attachment" (…))`.
fn has_file(structure: &Item) -> bool {
    let list = structure.list();
    let named = matches!(list, [Item::Text(kind), ..] if kind.eq_ignore_ascii_case(b"attachment"));
    named || list.iter().any(has_file)
}

fn people(list: Option<AddressList<'_>>) -> Value {
    let Some(list) = list else { return json!([]) };
    let one = |mailbox: mail_parser::Mailbox<'_>| {
        let address = ui::clean_line(mailbox.address()?, 300);
        Some(json!({"name": ui::clean_line(mailbox.name().unwrap_or_default(), 200), "address": address}))
    };
    Value::Array(list.mailboxes().filter_map(one).take(100).collect())
}

/// What the lists show of an e-mail.
fn mail(uid: u32, fields: &HashMap<String, Item>) -> Value {
    let raw = match fields.get("BODY[]") {
        Some(Item::Text(raw)) => raw.as_slice(),
        _ => &[],
    };
    let parsed = MessageParser::default().parse_headers(raw).unwrap_or_default();
    // Bridge puts the time Proton shows on the web here.
    let date = received(fields.get("INTERNALDATE")).map(|at| at.timestamp()).or_else(|| Some(parsed.date()?.to_timestamp()));
    let date = date.and_then(|seconds| DateTime::from_timestamp(seconds, 0)).map(|at| at.with_timezone(&Local).to_rfc3339()).unwrap_or_default();
    let header = |name: &str| parsed.headers().get(name).map(|header| ui::clean_line(&String::from_utf8_lossy(header.raw_value()), 4000)).unwrap_or_default();
    let read = fields.get("FLAGS").is_some_and(|flags| flags.list().iter().any(|flag| flag.is("\\Seen")));
    json!({
        "uid": uid, "subject": ui::clean_line(parsed.subject().unwrap_or_default(), 500), "date": date, "read": read,
        "from": people(parsed.from()), "to": people(parsed.to()), "cc": people(parsed.cc()), "reply": people(parsed.reply_to()),
        "file": fields.get("BODYSTRUCTURE").is_some_and(has_file),
        "message": header("Message-ID"), "references": header("References"), "proton": header("X-Pm-Internal-Id"),
    })
}

/// What a list shows: a folder, one of its filters, and words of the subject or the sender.
#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    pub path: String,
    pub filter: String,
    pub query: String,
}

/// The e-mails of a listing, newest first, and which of the first `scanned` have a file.
struct Order {
    listing: Listing,
    uids: Vec<u32>,
    scanned: usize,
    files: Vec<u32>,
}

impl Order {
    fn shown(&self) -> &[u32] {
        if self.listing.filter == "attachment" { &self.files } else { &self.uids }
    }

    fn forget(&mut self, gone: &HashSet<u32>) {
        self.scanned -= self.uids[..self.scanned].iter().filter(|uid| gone.contains(uid)).count();
        self.uids.retain(|uid| !gone.contains(uid));
        self.files.retain(|uid| !gone.contains(uid));
    }
}

enum Part<'a> {
    Raw(&'a str),
    /// Anything from outside: a password, a folder, words to search for.
    Text(&'a str),
}
use Part::{Raw, Text};

pub struct Imap {
    wire: Wire,
    account: Account,
    count: u32,
    abilities: String,
    selected: Option<(String, u32)>,
    order: Option<Order>,
}

/// The connection stays open between two actions. After any trouble it is not put back, and the
/// next action starts a new one.
static OPEN: Mutex<Option<Imap>> = Mutex::const_new(None);

pub async fn open(account: &Account) -> Result<Imap, Trouble> {
    let known = OPEN.lock().await.take().filter(|imap| imap.account == *account);
    if let Some(mut imap) = known {
        if within(5, imap.run(&[Raw("NOOP")])).await.is_ok() {
            return Ok(imap);
        }
    }
    within(40, Imap::sign_in(account)).await
}

pub async fn keep(imap: Imap) {
    *OPEN.lock().await = Some(imap);
}

impl Imap {
    async fn sign_in(account: &Account) -> Result<Self, Trouble> {
        let wire = Wire::connect(&account.server).await?;
        let mut imap = Self { wire, account: account.clone(), count: 0, abilities: String::new(), selected: None, order: None };
        let greeting = imap.answer().await?;
        if !parse(&greeting).get(1).is_some_and(|word| word.is("OK")) {
            return Err(Trouble::Refused(reason(&greeting, "")));
        }
        if !imap.wire.secure {
            if imap.run(&[Raw("STARTTLS")]).await.is_ok() {
                imap.wire = imap.wire.encrypt(&account.server).await?;
            } else if !account.server.local() {
                return Err(Trouble::Unencrypted);
            }
        }
        imap.run(&[Raw("LOGIN "), Text(&account.username), Raw(" "), Text(&account.password)]).await.map_err(|trouble| match trouble {
            Trouble::Refused(_) => Trouble::Rejected,
            other => other,
        })?;
        let abilities = imap.run(&[Raw("CAPABILITY")]).await?;
        imap.abilities = abilities.iter().flatten().map(|item| item.text().to_ascii_uppercase()).collect::<Vec<_>>().join(" ");
        Ok(imap)
    }

    fn can(&self, ability: &str) -> bool {
        self.abilities.split(' ').any(|known| known == ability)
    }

    /// One line, and the literals and lines that belong to it.
    async fn answer(&mut self) -> Result<Vec<u8>, Trouble> {
        let mut all = vec![];
        loop {
            let line = self.wire.line().await?;
            let end = line.trim_ascii_end();
            let count = end.iter().rposition(|byte| *byte == b'{').filter(|_| end.ends_with(b"}"));
            let count = count.and_then(|at| std::str::from_utf8(&end[at + 1..end.len() - 1]).ok()?.parse::<usize>().ok());
            all.extend_from_slice(&line);
            let Some(count) = count else { return Ok(all) };
            if all.len().saturating_add(count) > ANSWER {
                return Err(Trouble::Refused("This is larger than this extension can load. Open it in Proton Mail.".into()));
            }
            self.wire.bytes(count, &mut all).await?;
        }
    }

    /// Sends a command and collects the answers before its end.
    async fn run(&mut self, parts: &[Part<'_>]) -> Result<Vec<Vec<Item>>, Trouble> {
        self.count += 1;
        let tag = format!("T{}", self.count);
        let mut answers = vec![];
        let mut line = format!("{tag} ").into_bytes();
        for part in parts {
            match part {
                Raw(text) => line.extend_from_slice(text.as_bytes()),
                Text(text) if text.len() < 1000 && text.bytes().all(|byte| (b' '..=b'~').contains(&byte) && byte != b'"' && byte != b'\\') => {
                    line.extend_from_slice(format!("\"{text}\"").as_bytes());
                }
                Text(text) => {
                    line.extend_from_slice(format!("{{{}}}\r\n", text.len()).as_bytes());
                    self.wire.send(&line).await?;
                    loop {
                        let answer = self.answer().await?;
                        if answer.starts_with(b"+") {
                            break;
                        }
                        self.sort(&tag, answer, &mut answers)?;
                    }
                    line = text.as_bytes().to_vec();
                }
            }
        }
        line.extend_from_slice(b"\r\n");
        self.wire.send(&line).await?;
        loop {
            let answer = self.answer().await?;
            if self.sort(&tag, answer, &mut answers)? {
                return Ok(answers);
            }
        }
    }

    /// Whether the command ended well with this answer. Other answers are collected.
    fn sort(&self, tag: &str, answer: Vec<u8>, answers: &mut Vec<Vec<Item>>) -> Result<bool, Trouble> {
        let Some(rest) = answer.strip_prefix(tag.as_bytes()).and_then(|rest| rest.strip_prefix(b" ")) else {
            answers.push(parse(&answer));
            return Ok(false);
        };
        if rest.get(..2).is_some_and(|word| word.eq_ignore_ascii_case(b"OK")) {
            return Ok(true);
        }
        let words = String::from_utf8_lossy(rest);
        let words = words.trim_start_matches("NO ").trim_start_matches("BAD ");
        Err(Trouble::Refused(reason(words.as_bytes(), &self.account.password)))
    }

    pub async fn folders(&mut self) -> Result<Vec<Value>, Trouble> {
        let answers = within(30, self.run(&[Raw("LIST \"\" \"*\"")])).await?;
        let folders = answers.iter().filter(|answer| answer.get(1).is_some_and(|word| word.is("LIST"))).filter_map(|answer| {
            let (flags, separator, path) = (answer.get(2)?.list(), answer.get(3)?, answer.get(4)?.text());
            let has = |flag: &str| flags.iter().any(|known| known.is(flag));
            let separator = if separator.is("NIL") { String::new() } else { separator.text() };
            let marks = [("\\Inbox", "inbox"), ("\\Drafts", "drafts"), ("\\Sent", "sent"), ("\\Archive", "archive"), ("\\Trash", "trash"), ("\\Junk", "spam"), ("\\Flagged", "starred"), ("\\All", "all mail")];
            let low = path.to_lowercase();
            // Not every folder of Bridge has a mark, but the names are fixed.
            let role = marks.iter().find(|mark| has(mark.0)).or_else(|| marks.iter().find(|mark| mark.1 == low)).map_or("", |mark| mark.1);
            let parts: Vec<&str> = if separator.is_empty() { vec![&path] } else { path.split(separator.as_str()).collect() };
            let parent = parts[..parts.len() - 1].join(&separator);
            let name = if role == "inbox" { "Inbox".to_owned() } else { folder_name(parts[parts.len() - 1]) };
            Some(json!({"path": path, "name": name, "parent": parent, "role": role, "open": !has("\\Noselect") && !has("\\NonExistent")}))
        });
        Ok(folders.take(2000).collect())
    }

    /// How many e-mails are in a folder, and how many are unread.
    pub async fn count(&mut self, folder: &mut Value) -> Result<(), Trouble> {
        let path = folder["path"].as_str().unwrap_or_default().to_owned();
        let answers = match within(30, self.run(&[Raw("STATUS "), Text(&path), Raw(" (MESSAGES UNSEEN)")])).await {
            // A folder that was just removed does not spoil the others.
            Err(Trouble::Refused(_)) => return Ok(()),
            answers => answers?,
        };
        let numbers = answers.iter().filter(|answer| answer.get(1).is_some_and(|word| word.is("STATUS"))).filter_map(|answer| Some(answer.get(3)?.list()));
        for [name, value] in numbers.flat_map(|list| list.as_chunks::<2>().0) {
            folder[if name.is("UNSEEN") { "unread" } else { "total" }] = json!(value.text().parse::<u64>().unwrap_or(0));
        }
        Ok(())
    }

    /// Opens a folder and hands back its version. With a known version, message numbers from another
    /// one are not used: they would mean other e-mails.
    pub async fn select(&mut self, path: &str, known: Option<u32>) -> Result<u32, Trouble> {
        let version = match &self.selected {
            Some((selected, version)) if selected == path => *version,
            _ => {
                self.selected = None;
                let answers = within(30, self.run(&[Raw("SELECT "), Text(path)])).await?;
                let version = answers.iter().flatten().find_map(|item| match item {
                    Item::Word(word) => word.strip_prefix("[UIDVALIDITY ")?.strip_suffix(']')?.parse().ok(),
                    _ => None,
                });
                let version = version.unwrap_or(0);
                self.selected = Some((path.to_owned(), version));
                version
            }
        };
        if known.is_some_and(|known| known != version) { Err(Trouble::Changed) } else { Ok(version) }
    }

    async fn fetch(&mut self, uids: &[u32], what: &str, seconds: u64) -> Result<Vec<(u32, HashMap<String, Item>)>, Trouble> {
        let mut found = vec![];
        for set in sets(uids) {
            let answers = within(seconds, self.run(&[Raw("UID FETCH "), Raw(&set), Raw(" (UID "), Raw(what), Raw(")")])).await?;
            found.extend(fetched(&answers));
        }
        Ok(found)
    }

    /// Message numbers follow the order in which e-mails came to the folder, not their dates.
    async fn put_in_order(&mut self, listing: &Listing) -> Result<(), Trouble> {
        let query = listing.query.as_str();
        let state = match listing.filter.as_str() {
            "unread" => "UNSEEN",
            "read" => "SEEN",
            _ => "ALL",
        };
        let mut parts = vec![Raw(if query.is_ascii() { "UID SEARCH " } else { "UID SEARCH CHARSET UTF-8 " }), Raw(state)];
        if !query.is_empty() {
            parts.extend([Raw(" OR SUBJECT "), Text(query), Raw(" FROM "), Text(query)]);
        }
        let answers = within(60, self.run(&parts)).await?;
        let found = answers.iter().filter(|answer| answer.get(1).is_some_and(|word| word.is("SEARCH"))).flat_map(|answer| &answer[2..]);
        let uids: Vec<u32> = found.filter_map(|item| item.text().parse().ok()).collect();
        let mut dated: Vec<(i64, u32)> = vec![];
        for (uid, fields) in self.fetch(&uids, "INTERNALDATE", 60).await? {
            dated.push((received(fields.get("INTERNALDATE")).map_or(0, |at| at.timestamp()), uid));
        }
        dated.sort_unstable_by(|a, b| b.cmp(a));
        dated.dedup();
        self.order = Some(Order { listing: listing.clone(), uids: dated.into_iter().map(|entry| entry.1).collect(), scanned: 0, files: vec![] });
        Ok(())
    }

    /// The next `count` e-mails after the `known` ones, newest first, and whether there are more.
    pub async fn page(&mut self, listing: &Listing, known: &[u32], count: usize) -> Result<(Vec<Value>, bool), Trouble> {
        let same = self.order.as_ref().is_some_and(|order| order.listing == *listing);
        if known.is_empty() || !same {
            self.put_in_order(listing).await?;
        }
        let Some(mut order) = self.order.take() else { return Ok((vec![], false)) };
        let mut mails: Vec<Value> = vec![];
        let start = |order: &Order| order.shown().iter().rposition(|uid| known.contains(uid)).map_or(0, |at| at + 1);
        loop {
            while listing.filter == "attachment" && order.files.len() < start(&order) + count && order.scanned < order.uids.len() {
                let chunk: Vec<u32> = order.uids.iter().skip(order.scanned).take(SCAN).copied().collect();
                let files: HashSet<u32> = self.fetch(&chunk, "BODYSTRUCTURE", 60).await?.iter().filter(|(_, fields)| fields.get("BODYSTRUCTURE").is_some_and(has_file)).map(|found| found.0).collect();
                order.files.extend(chunk.iter().filter(|uid| files.contains(uid)));
                order.scanned += chunk.len();
            }
            let wanted: Vec<u32> = order.shown().iter().skip(start(&order) + mails.len()).take(count - mails.len()).copied().collect();
            if wanted.is_empty() {
                break;
            }
            let mut found: HashMap<u32, Value> = HashMap::new();
            for (uid, fields) in self.fetch(&wanted, &format!("FLAGS INTERNALDATE BODYSTRUCTURE {HEADERS}"), 60).await? {
                let mail = mail(uid, &fields);
                let fits = match listing.filter.as_str() {
                    "unread" => mail["read"] == false,
                    "read" => mail["read"] == true,
                    _ => true,
                };
                if fits {
                    found.insert(uid, mail);
                }
            }
            // E-mails that were moved or read meanwhile leave the order, and the page is filled up.
            let gone: HashSet<u32> = wanted.iter().filter(|uid| !found.contains_key(uid)).copied().collect();
            mails.extend(wanted.iter().filter_map(|uid| found.remove(uid)));
            if gone.is_empty() {
                break;
            }
            order.forget(&gone);
        }
        let more = order.shown().len() > start(&order) + mails.len() || (listing.filter == "attachment" && order.scanned < order.uids.len());
        self.order = Some(order);
        Ok((mails, more))
    }

    /// The first `limit` bytes of messages. This does not mark them as read.
    pub async fn messages(&mut self, uids: &[u32], limit: usize) -> Result<Vec<(u32, Vec<u8>)>, Trouble> {
        let found = self.fetch(uids, &format!("BODY.PEEK[]<0.{limit}>"), 120).await?;
        Ok(found
            .into_iter()
            .filter_map(|(uid, mut fields)| match fields.remove("BODY[]") {
                Some(Item::Text(raw)) => Some((uid, raw)),
                _ => None,
            })
            .collect())
    }

    pub async fn message(&mut self, uid: u32, limit: usize) -> Result<Vec<u8>, Trouble> {
        self.messages(&[uid], limit).await?.pop().map(|found| found.1).ok_or(Trouble::Changed)
    }

    async fn exists(&mut self, uid: u32) -> Result<(), Trouble> {
        if self.fetch(&[uid], "FLAGS", 30).await?.is_empty() { Err(Trouble::Changed) } else { Ok(()) }
    }

    pub async fn mark(&mut self, uid: u32, read: bool) -> Result<(), Trouble> {
        self.exists(uid).await?;
        let change = format!("UID STORE {uid} {}FLAGS.SILENT (\\Seen)", if read { '+' } else { '-' });
        within(30, self.run(&[Raw(&change)])).await.map(|_| ())
    }

    pub async fn move_to(&mut self, uid: u32, path: &str) -> Result<(), Trouble> {
        self.exists(uid).await?;
        if self.can("MOVE") {
            return within(60, self.run(&[Raw(&format!("UID MOVE {uid} ")), Text(path)])).await.map(|_| ());
        }
        if !self.can("UIDPLUS") {
            return Err(Trouble::Refused("This server can neither move an e-mail nor remove a single one.".into()));
        }
        within(60, self.run(&[Raw(&format!("UID COPY {uid} ")), Text(path)])).await?;
        self.erase(uid).await
    }

    /// Removes one e-mail. A plain EXPUNGE would take others with it, so it is not used.
    pub async fn delete(&mut self, uid: u32) -> Result<(), Trouble> {
        self.exists(uid).await?;
        if !self.can("UIDPLUS") {
            return Err(Trouble::Refused("This server cannot remove a single e-mail.".into()));
        }
        self.erase(uid).await
    }

    async fn erase(&mut self, uid: u32) -> Result<(), Trouble> {
        within(30, self.run(&[Raw(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"))])).await?;
        within(60, self.run(&[Raw(&format!("UID EXPUNGE {uid}"))])).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_with_literals() {
        let raw = b"* 3 FETCH (UID 9 FLAGS (\\Seen) BODY[HEADER.FIELDS (FROM TO)] {4}\r\na)\r\n INTERNALDATE \" 5-Mar-2026 14:22:01 +0100\" X NIL)\r\n";
        let found = fetched(&[parse(raw)]);
        assert_eq!(found.len(), 1);
        let (uid, fields) = &found[0];
        assert_eq!((*uid, &fields["BODY[]"]), (9, &Item::Text(b"a)\r\n".to_vec())));
        assert_eq!(received(fields.get("INTERNALDATE")).unwrap().to_rfc3339(), "2026-03-05T14:22:01+01:00");
        assert_eq!(parse(b"* OK [UIDVALIDITY 7] fine \"a \\\" b\""), [Item::Word("*".into()), Item::Word("OK".into()), Item::Word("[UIDVALIDITY 7]".into()), Item::Word("fine".into()), Item::Text(b"a \" b".to_vec())]);
        // Broken input ends without a panic or a loop.
        for raw in [&b")((\"x"[..], b"{", b"{9}\r\nab", b"{x}", b"\"\\", b"[", b"]("] {
            parse(raw);
        }
    }

    #[test]
    fn files_are_found_in_the_structure() {
        let with = parse(b"((\"TEXT\" \"PLAIN\" NIL)(\"APPLICATION\" \"PDF\" (\"NAME\" \"attachment\") NIL NIL \"BASE64\" 10 NIL (\"ATTACHMENT\" (\"FILENAME\" \"a.pdf\"))) \"MIXED\")");
        let without = parse(b"((\"TEXT\" \"PLAIN\" (\"NAME\" \"attachment\"))(\"IMAGE\" \"PNG\" NIL (\"INLINE\" NIL)) \"RELATED\")");
        assert!(has_file(&with[0]) && !has_file(&without[0]));
    }

    #[test]
    fn folder_names_are_decoded() {
        for (raw, name) in [("Folders", "Folders"), ("R&D", "R&D"), ("R&-D", "R&D"), ("&BB8EQAQ4BDIENQRC-", "Привет"), ("Entw&APw-rfe", "Entwürfe"), ("&!!-x", "x")] {
            assert_eq!(folder_name(raw), name, "{raw}");
        }
    }

    #[test]
    fn numbers_become_ranges() {
        assert_eq!(sets(&[5, 3, 4, 9, 9, 1]), ["1,3:5,9"]);
        assert_eq!(sets(&[]), Vec::<String>::new());
        assert_eq!(sets(&(0..1000).map(|n| n * 2).collect::<Vec<_>>()).len(), 5);
        assert_eq!(sets(&[u32::MAX, u32::MAX - 1]), ["4294967294:4294967295"]);
    }

    #[test]
    fn headers_become_a_mail() {
        let headers = "From: =?UTF-8?B?0JDQvdC90LA=?= <anna@example.com>\r\nTo: b@example.com, C <c@example.com>\r\nSubject: =?UTF-8?Q?Caf=C3=A9?=\r\n menu\r\nMessage-ID: <1@example.com>\r\nX-Pm-Internal-Id: abc==\r\n\r\n";
        let fields = HashMap::from([("BODY[]".to_owned(), Item::Text(headers.into())), ("INTERNALDATE".to_owned(), Item::Text(b"05-Mar-2026 14:22:01 +0000".to_vec()))]);
        let mail = mail(4, &fields);
        assert_eq!((&mail["subject"], &mail["from"][0]["name"], &mail["to"][1]["address"]), (&json!("Café menu"), &json!("Анна"), &json!("c@example.com")));
        assert_eq!((&mail["proton"], &mail["message"], &mail["read"], &mail["file"]), (&json!("abc=="), &json!("<1@example.com>"), &json!(false), &json!(false)));
        assert!(DateTime::parse_from_rfc3339(mail["date"].as_str().unwrap()).unwrap().timestamp() == 1_772_720_521);
        assert_eq!(super::mail(1, &HashMap::new())["from"], json!([]));
    }

    #[test]
    fn an_order_forgets_what_is_gone() {
        let listing = Listing { path: "INBOX".into(), filter: "attachment".into(), query: String::new() };
        let mut order = Order { listing, uids: vec![9, 8, 7, 6], scanned: 3, files: vec![9, 7] };
        order.forget(&HashSet::from([9, 6]));
        assert_eq!((order.uids.as_slice(), order.scanned, order.shown()), (&[8, 7][..], 2, &[7][..]));
    }
}
