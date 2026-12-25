//! Proton Mail through Proton Mail Bridge: mailboxes, search, reading, answering and files.
//! The decrypted text of e-mails stays in memory. Only the original for the browser becomes a file,
//! and that one is removed after a minute.
use crate::kit::{self, addresses, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Days, Local};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::{Duration, Instant, SystemTime}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod body;
mod imap;
mod net;
mod smtp;

use imap::{Account, Listing};
use net::{Server, Trouble};

const FILTERS: [(&str, &str); 4] = [("all", "All"), ("unread", "Unread"), ("read", "Read"), ("attachment", "Has Attachment")];
/// E-mails in one list. Each has many actions, and the app limits the size of a view.
const MOST: usize = 400;
/// Enough for the text of a message; what follows are its files.
const READABLE: usize = 2 * 1024 * 1024;
const WHOLE: usize = 64 * 1024 * 1024;
/// How much of a message the preview looks at, and for how long previews are loaded.
const GLANCE: usize = 64 * 1024;
const PATIENCE: Duration = Duration::from_secs(8);
const ORIGINAL: Duration = Duration::from_secs(60);

struct Proton<'a> {
    command: &'a str,
    preferences: &'a Value,
}

fn number_of(value: &Value) -> Result<u32, Fault> {
    value.as_u64().and_then(|uid| u32::try_from(uid).ok()).ok_or_else(|| "This e-mail is gone".into())
}

fn titled(mail: &Value) -> String {
    let subject = text(mail, "subject");
    if subject.is_empty() { "No subject".into() } else { subject.into() }
}

fn person(address: &Value) -> String {
    let name = text(address, "name");
    if name.is_empty() { text(address, "address").into() } else { name.into() }
}

fn full(list: &Value) -> String {
    let one = |person: &Value| if text(person, "name").is_empty() { text(person, "address").to_owned() } else { format!("{} <{}>", text(person, "name"), text(person, "address")) };
    kit::array(list).iter().map(one).collect::<Vec<_>>().join(", ")
}

fn bare(list: &Value) -> Vec<String> {
    kit::array(list).iter().map(|person| text(person, "address").to_owned()).filter(|address| !address.is_empty()).collect()
}

fn find(screen: &Value, uid: &Value) -> Result<Value, Fault> {
    let known = std::iter::once(&screen["mail"]).chain(kit::array(&screen["mails"]));
    known.into_iter().find(|mail| mail.is_object() && mail["uid"] == *uid).cloned().ok_or_else(|| "This e-mail is not in the list any more".into())
}

fn size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// The headings of the list: today, yesterday, then one for each month.
fn heading(date: &str, today: chrono::NaiveDate) -> String {
    let Ok(at) = DateTime::parse_from_rfc3339(date) else { return "Without a Date".into() };
    let day = at.with_timezone(&Local).date_naive();
    if day == today {
        "Today".into()
    } else if Some(day) == today.checked_sub_days(Days::new(1)) {
        "Yesterday".into()
    } else {
        day.format("%B %Y").to_string()
    }
}

fn mails_screen(path: &str, name: &str, filter: &str, preview: bool) -> Value {
    json!({"page": "mails", "server": true, "path": path, "name": name, "filter": filter, "preview": preview})
}

impl Proton<'_> {
    fn server(&self, protocol: &'static str, host: &str, port: &str, default: u16) -> Result<Server, Fault> {
        let (host, port) = (text(self.preferences, host).trim(), text(self.preferences, port).trim());
        let port = if port.is_empty() { Some(default) } else { port.parse().ok().filter(|port| *port > 0) };
        let port = port.ok_or_else(|| Fault::setup("Check the Settings", format!("The {protocol} port must be a number from 1 to 65535.")))?;
        let host = if host.is_empty() { "127.0.0.1" } else { host.trim_matches(['[', ']']) };
        Ok(Server { protocol, host: host.into(), port, pin: net::plain_fingerprint(text(self.preferences, "fingerprint")) })
    }

    fn account(&self) -> Result<Account, Fault> {
        let (username, password) = (text(self.preferences, "username").trim(), text(self.preferences, "password"));
        if username.is_empty() || password.is_empty() {
            return Err(Fault::setup("Sign-In Missing", "Enter the username and password that Proton Mail Bridge shows in its mailbox details."));
        }
        Ok(Account { server: self.server("IMAP", "imapHost", "imapPort", 1143)?, username: username.into(), password: password.into() })
    }

    fn on(&self, name: &str) -> bool {
        self.preferences[name] == true
    }

    async fn load_mailboxes(account: &Account, screen: &mut Value) -> Result<(), Trouble> {
        let mut imap = imap::open(account).await?;
        let mut folders = imap.folders().await?;
        for folder in folders.iter_mut().filter(|folder| folder["open"] == true).take(200) {
            imap.count(folder).await?;
        }
        imap::keep(imap).await;
        screen["folders"] = json!(folders);
        Ok(())
    }

    /// Where archived and deleted e-mails go, and what this folder is.
    fn places(screen: &mut Value, folders: &[Value]) {
        let path = text(screen, "path").to_owned();
        let place = |role: &str| folders.iter().find(|folder| text(folder, "role") == role).map(|folder| text(folder, "path").to_owned());
        let here = folders.iter().find(|folder| text(folder, "path") == path).map_or("", |folder| text(folder, "role"));
        screen["role"] = json!(here);
        screen["trash"] = json!(place("trash"));
        screen["archive"] = json!(place("archive"));
    }

    async fn load_mails(&self, account: &Account, screen: &mut Value) -> Result<(), Trouble> {
        let path = text(screen, "path").to_owned();
        let appending = screen["appending"] == true;
        let mut imap = imap::open(account).await?;
        if !appending && screen["searching"] != true {
            let folders = imap.folders().await?;
            Self::places(screen, &folders);
            let mut children: Vec<Value> = folders.into_iter().filter(|folder| folder["open"] == true && text(folder, "parent") == path).take(50).collect();
            for folder in &mut children {
                imap.count(folder).await?;
            }
            screen["folders"] = json!(children);
        }
        let version = imap.select(&path, screen["version"].as_u64().filter(|_| appending).and_then(|version| u32::try_from(version).ok())).await?;
        let mut mails: Vec<Value> = if appending { kit::array(&screen["mails"]).to_vec() } else { vec![] };
        let known: Vec<u32> = mails.iter().filter_map(|mail| number_of(&mail["uid"]).ok()).collect();
        let filter = FILTERS.iter().find(|filter| screen["filter"] == filter.0).unwrap_or(&FILTERS[0]).0;
        let listing = Listing { path, filter: filter.into(), query: text(screen, "query").to_owned() };
        let count = text(self.preferences, "emailsToLoad").parse().ok().filter(|count| [25, 50, 100, 200].contains(count)).unwrap_or(50);
        let (page, more) = imap.page(&listing, &known, count).await?;
        mails.extend(page.into_iter().filter(|mail| !known.iter().any(|uid| mail["uid"] == *uid)));
        mails.truncate(MOST);
        if !appending {
            screen["previews"] = json!({});
        }
        if screen["preview"] == true {
            // Bridge fetches and decrypts every message for this, so it ends after a while.
            let began = Instant::now();
            let missing: Vec<u32> = mails.iter().filter_map(|mail| number_of(&mail["uid"]).ok()).filter(|uid| screen["previews"][uid.to_string()].is_null()).collect();
            for some in missing.chunks(10) {
                if began.elapsed() > PATIENCE {
                    break;
                }
                for (uid, raw) in imap.messages(some, GLANCE).await? {
                    screen["previews"][uid.to_string()] = json!(ui::bounded(&body::read(&raw).markdown(false), 4000));
                }
            }
        }
        imap::keep(imap).await;
        screen["mails"] = json!(mails);
        screen["more"] = json!(more && mails.len() < MOST);
        screen["version"] = json!(version);
        Ok(())
    }

    /// The beginning of the message, or all of it.
    async fn fetch(account: &Account, screen: &Value, uid: u32, limit: usize) -> Result<Vec<u8>, Trouble> {
        let mut imap = imap::open(account).await?;
        imap.select(text(screen, "path"), screen["version"].as_u64().and_then(|version| u32::try_from(version).ok())).await?;
        let raw = imap.message(uid, limit).await?;
        imap::keep(imap).await;
        Ok(raw)
    }

    async fn message(&self, screen: &Value, uid: &Value, limit: usize) -> Result<Vec<u8>, Fault> {
        let account = self.account()?;
        Self::fetch(&account, screen, number_of(uid)?, limit).await.map_err(|trouble| account.server.fault(trouble))
    }

    async fn change(account: &Account, screen: &Value, uid: u32, verb: &str, read: bool) -> Result<(), Trouble> {
        let missing = || Trouble::Refused("There is no such folder on the server.".into());
        let mut imap = imap::open(account).await?;
        imap.select(text(screen, "path"), screen["version"].as_u64().and_then(|version| u32::try_from(version).ok())).await?;
        match verb {
            "mark" => imap.mark(uid, read).await?,
            "archive" => imap.move_to(uid, screen["archive"].as_str().ok_or_else(missing)?).await?,
            "trash" => imap.move_to(uid, screen["trash"].as_str().ok_or_else(missing)?).await?,
            _ => imap.delete(uid).await?,
        }
        imap::keep(imap).await;
        Ok(())
    }

    async fn manage(&self, ctx: &ExtensionContext, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mail = find(screen, &data["uid"])?;
        let subject = titled(&mail);
        if verb == "delete" && !kit::confirm(ctx, "Delete Permanently?", &format!("“{subject}” cannot be brought back."), "Delete").await? {
            return Ok(After::Stay);
        }
        let read = data["read"] == true;
        let account = self.account()?;
        Self::change(&account, screen, number_of(&mail["uid"])?, verb, read).await.map_err(|trouble| account.server.fault(trouble))?;
        let said = match verb {
            "mark" if read => "Marked as Read",
            "mark" => "Marked as Unread",
            "archive" => "Archived",
            "trash" => "Moved to Trash",
            _ => "Deleted",
        };
        if text(screen, "page") == "mail" {
            screen["mail"]["read"] = json!(read);
            return Ok(if verb == "mark" { After::Changed(said.into(), subject) } else { After::Done(said.into(), subject) });
        }
        // All Mail keeps what was moved, under a new number.
        if verb != "mark" && text(screen, "role") == "all mail" {
            return Ok(After::Changed(said.into(), subject));
        }
        let filter = text(screen, "filter");
        let leaves = verb != "mark" || (filter == "unread" && read) || (filter == "read" && !read);
        let mails: Vec<Value> = kit::array(&screen["mails"])
            .iter()
            .filter(|known| !leaves || known["uid"] != mail["uid"])
            .map(|known| {
                let mut known = known.clone();
                if known["uid"] == mail["uid"] {
                    known["read"] = json!(read);
                }
                known
            })
            .collect();
        screen["mails"] = json!(mails);
        Ok(After::Said(said.into(), subject))
    }

    async fn respond(&self, data: &Value, screen: &Value) -> Result<After, Fault> {
        let mail = find(screen, &data["uid"])?;
        let raw = self.message(screen, &mail["uid"], READABLE).await?;
        Ok(After::Push(answer(&mail, text(data, "how"), &body::read(&raw).plain(), text(self.preferences, "username"))))
    }

    async fn send(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let mut errors = vec![];
        let mut read = |field: &'static str| {
            let list = addresses(text(form, field)).and_then(|list| match list.iter().find(|address| !address.is_ascii()) {
                Some(address) => Err(format!("{address} has letters that this extension cannot send to")),
                None => Ok(list),
            });
            list.unwrap_or_else(|error| {
                errors.push((field, error));
                vec![]
            })
        };
        let (to, cc, bcc) = (read("to"), read("cc"), read("bcc"));
        let subject = ui::clean_line(text(form, "subject"), 900);
        if to.is_empty() && !errors.iter().any(|error| error.0 == "to") {
            errors.push(("to", "Add at least one recipient".into()));
        }
        if subject.is_empty() {
            errors.push(("subject", "Enter a subject".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let account = self.account()?;
        let server = self.server("SMTP", "smtpHost", "smtpPort", 1025)?;
        if !kit::valid_address(&account.username) || !account.username.is_ascii() {
            return Err(Fault::setup("Check the Settings", "The username must be your e-mail address, because e-mails are sent from it."));
        }
        let mut lines = vec![format!("To: {}", to.join(", "))];
        lines.extend([("Cc", &cc), ("Bcc", &bcc)].iter().filter(|(_, list)| !list.is_empty()).map(|(name, list)| format!("{name}: {}", list.join(", "))));
        lines.push(format!("Subject: {subject}"));
        if !kit::confirm(ctx, "Send This E-mail?", &lines.join("\n"), "Send").await? {
            return Ok(After::Redraw);
        }
        let letter = smtp::Letter {
            from: account.username.clone(),
            to,
            cc,
            bcc,
            subject: subject.clone(),
            body: text(form, "body").to_owned(),
            markdown: text(self.preferences, "composeFormat") != "plaintext",
            answers: text(screen, "message").to_owned(),
            references: text(screen, "references").to_owned(),
        };
        smtp::send(&server, &account, &letter).await.map_err(|failure| match failure {
            smtp::Failure::NotSent(trouble) => server.fault(trouble),
            smtp::Failure::Unclear => Fault::titled("It May Have Been Sent", "The connection ended after the e-mail was handed over. Look in Sent before you send it again."),
        })?;
        if screen["root"] == true {
            *screen = json!({"page": "compose", "root": true});
            return Ok(After::Said("E-mail Sent".into(), subject));
        }
        Ok(After::Done("E-mail Sent".into(), subject))
    }

    async fn save(&self, data: &Value, screen: &Value) -> Result<After, Fault> {
        let names: Vec<String> = kit::array(&screen["files"]).iter().map(|file| text(file, "name").to_owned()).collect();
        let raw = self.message(screen, &screen["uid"], WHOLE).await?;
        let mut folder = downloads()?;
        let wanted: Vec<usize> = match data.as_u64().and_then(|index| usize::try_from(index).ok()) {
            Some(index) => vec![index],
            None => {
                folder = own_folder(&folder).await?;
                (0..names.len()).collect()
            }
        };
        let mut last = folder.clone();
        for index in &wanted {
            let (Some(bytes), Some(name)) = (body::file(&raw, *index), names.get(*index)) else {
                return Err("This file is not in the e-mail any more. Refresh the list.".into());
            };
            last = save_new(folder.clone(), name.clone(), bytes).await?;
        }
        Ok(match wanted.len() {
            1 => After::Said("Saved".into(), last.to_string_lossy().into_owned()),
            count => After::Said(format!("Saved {count} Files"), folder.to_string_lossy().into_owned()),
        })
    }

    async fn open_original(&self, ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
        let mail = find(screen, &data["uid"])?;
        let raw = self.message(screen, &mail["uid"], WHOLE).await?;
        let page = body::page(&raw, &titled(&mail)).ok_or_else(|| Fault::titled("No Original", "This e-mail has only plain text, which is already shown."))?;
        let folder = ctx.paths.temp_dir.join("proton-mail-originals");
        let name = format!("{}.html", kit::random_hex(16)?);
        let file = tokio::task::spawn_blocking(move || {
            remove_old(&folder);
            write_private(&folder, &name, page.as_bytes())
        });
        let file = file.await.map_err(|_| "Saving the page was interrupted")?.map_err(|_| Fault::titled("Not Opened", "The page for the browser could not be saved."))?;
        let opened = ui::checked(sdk::open(ctx, &file.to_string_lossy()).await?, "No browser could open the e-mail");
        // Long enough for the browser to read it. If this process ends first, the next original removes it.
        tokio::spawn(async move {
            tokio::time::sleep(ORIGINAL).await;
            let _ = tokio::fs::remove_file(file).await;
        });
        opened?;
        Ok(After::Stay)
    }
}

/// A form that answers an e-mail or passes it on.
fn answer(mail: &Value, how: &str, plain: &str, me: &str) -> Value {
    let subject = text(mail, "subject");
    let mark = if how == "forward" { "Fwd:" } else { "Re:" };
    let marked = subject.get(..mark.len()).is_some_and(|start| start.eq_ignore_ascii_case(mark));
    let subject = if marked { subject.to_owned() } else { format!("{mark} {subject}").trim().to_owned() };
    let date = kit::moment(text(mail, "date"), "%-d %b %Y, %H:%M");
    let plain = ui::bounded(plain, 60_000);
    let (mut to, mut cc): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let quote = if how == "forward" {
        let head = [("From", full(&mail["from"])), ("Date", date), ("Subject", text(mail, "subject").to_owned()), ("To", full(&mail["to"])), ("Cc", full(&mail["cc"]))];
        let head: Vec<String> = head.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("{name}: {value}")).collect();
        format!("\n\n---------- Forwarded message ----------\n{}\n\n{plain}", head.join("\n"))
    } else {
        to = bare(&mail[if kit::array(&mail["reply"]).is_empty() { "from" } else { "reply" }]);
        if how == "reply-all" {
            to.extend(bare(&mail["to"]));
            cc = bare(&mail["cc"]);
        }
        let mut seen: Vec<String> = if how == "reply-all" && to.len() + cc.len() > 1 { vec![me.trim().to_lowercase()] } else { vec![] };
        let mut fresh = |address: &String| {
            let low = address.to_lowercase();
            let new = !seen.contains(&low);
            seen.push(low);
            new
        };
        to.retain(&mut fresh);
        cc.retain(&mut fresh);
        let lines: Vec<String> = plain.lines().map(|line| format!("> {line}").trim_end().to_owned()).collect();
        format!("\n\nOn {date}, {} wrote:\n{}", person(&mail["from"][0]), lines.join("\n"))
    };
    let answers = if how == "forward" { "" } else { text(mail, "message") };
    json!({
        "page": "compose", "how": how, "to": to.join(", "), "cc": cc.join(", "), "subject": subject, "body": quote,
        "message": answers, "references": if answers.is_empty() { "" } else { text(mail, "references") }, "file": how == "forward" && mail["file"] == true,
    })
}

// --- files --------------------------------------------------------------------------------------

/// The user's Downloads folder. The test build only takes a folder named by the test.
fn downloads() -> Result<PathBuf, String> {
    let folder = if cfg!(feature = "fixture-network") { std::env::var_os("TEZBAR_PORT_DOWNLOADS").map(PathBuf::from) } else { dirs::download_dir() };
    folder.filter(|folder| folder.is_dir()).ok_or_else(|| "Your Downloads folder was not found".into())
}

async fn own_folder(downloads: &Path) -> Result<PathBuf, String> {
    let name = format!("proton-attachments-{}", Local::now().format("%Y%m%dT%H%M%S"));
    for attempt in 1..100 {
        let folder = downloads.join(if attempt == 1 { name.clone() } else { format!("{name} ({attempt})") });
        match tokio::fs::create_dir(&folder).await {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => break,
        }
    }
    Err("A folder in Downloads could not be created".into())
}

/// Saves without replacing anything. Windows is told that the file came from elsewhere.
async fn save_new(folder: PathBuf, name: String, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let work = move || {
        let (stem, end) = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map_or((name.as_str(), String::new()), |(stem, end)| (stem, format!(".{end}")));
        for attempt in 0..1000 {
            let file = folder.join(if attempt == 0 { name.clone() } else { format!("{stem} ({attempt}){end}") });
            match std::fs::File::options().write(true).create_new(true).open(&file) {
                Ok(mut open) => {
                    if std::io::Write::write_all(&mut open, &bytes).is_err() {
                        drop(open);
                        let _ = std::fs::remove_file(&file);
                        return Err("The file could not be saved. Check the free space of the disk.");
                    }
                    drop(open);
                    #[cfg(windows)]
                    {
                        let mut mark = file.clone().into_os_string();
                        mark.push(":Zone.Identifier");
                        let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
                    }
                    return Ok(file);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err("The file could not be saved in Downloads"),
            }
        }
        Err("There are too many files with this name")
    };
    Ok(tokio::task::spawn_blocking(work).await.map_err(|_| "Saving the file was interrupted")??)
}

fn write_private(folder: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let file = folder.join(name);
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(&file)?, bytes)?;
    Ok(file)
}

fn remove_old(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let age = entry.metadata().and_then(|file| file.modified()).ok().and_then(|at| SystemTime::now().duration_since(at).ok());
        if age.is_some_and(|age| age > ORIGINAL) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// --- screens ------------------------------------------------------------------------------------

fn icon_of(folder: &Value) -> Value {
    match text(folder, "role") {
        "inbox" => kit::icon("envelope", "blue"),
        "starred" => kit::icon("star", "yellow"),
        "sent" => kit::icon("arrow-right", "secondary"),
        "spam" => kit::icon("exclamationmark", "secondary"),
        _ => kit::icon("folder", "secondary"),
    }
}

fn folder_row(folder: &Value, screen: &Value, view: &mut View) -> Value {
    let (path, name) = (text(folder, "path"), text(folder, "name"));
    let filter = if text(screen, "filter").is_empty() { "all" } else { text(screen, "filter") };
    let unread = folder["unread"].as_u64().filter(|count| *count > 0).map(|count| count.to_string()).unwrap_or_default();
    let actions = vec![
        view.action("Open Folder", "push", mails_screen(path, name, filter, screen["preview"] == true)),
        view.action("Write New E-mail", "push", json!({"page": "compose"})),
        kit::refresh(view),
    ];
    let accessories = vec![kit::tag(unread, "blue"), kit::note(kit::show(&folder["total"]))];
    Row { id: &format!("folder:{path}"), title: name, icon: icon_of(folder), accessories, actions, ..Row::default() }.build()
}

fn draw_mailboxes(screen: &Value, view: &mut View) -> Page {
    let folders: Vec<&Value> = kit::array(&screen["folders"]).iter().filter(|folder| folder["open"] == true).collect();
    let mut children = vec![];
    for (title, parent) in [("Mailboxes", ""), ("Folders", "Folders"), ("Labels", "Labels")] {
        let mut here: Vec<&&Value> = folders.iter().filter(|folder| text(folder, "parent") == parent).collect();
        // The usual mailboxes first, the others by name.
        let place = |folder: &Value| ["inbox", "drafts", "sent", "starred", "archive", "spam", "trash", "all mail"].iter().position(|role| text(folder, "role") == *role).unwrap_or(99);
        here.sort_by_key(|folder| (place(folder), text(folder, "name").to_lowercase()));
        if !here.is_empty() {
            children.push(ui::section(title, here.into_iter().map(|folder| folder_row(folder, screen, view)).collect()));
        }
    }
    if children.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", "No Mailboxes", "Bridge may still be loading the account. Refresh in a moment.", &ids));
    }
    Page::new("Mailboxes", kit::list(children, json!({"searchBarPlaceholder": "Find a mailbox"})))
}

/// The address of the e-mail on the web, or of a search for it.
fn on_the_web(mail: &Value) -> String {
    match text(mail, "proton") {
        "" => format!("https://mail.proton.me/u/0/almost-all-mail#keyword={}", sdk::encode_component(text(mail, "subject"))),
        id => format!("https://mail.proton.me/u/0/almost-all-mail/{}", sdk::encode_component(id)),
    }
}

/// What can be done with an e-mail, in a list and in its own view.
fn mail_actions(mail: &Value, screen: &Value, view: &mut View) -> Vec<String> {
    let uid = &mail["uid"];
    let mut ids = vec![];
    let mut add = |title: &str, verb: &str, data: Value, key: &str| {
        ids.push(view.action(title, verb, data));
        if !key.is_empty() {
            kit::key(view, key);
        }
    };
    if text(screen, "page") == "mails" {
        add("Read E-mail", "expand", json!({"uid": uid}), "");
    }
    add("Reply", "respond", json!({"uid": uid, "how": "reply"}), "");
    add("Reply All", "respond", json!({"uid": uid, "how": "reply-all"}), "");
    add("Forward", "respond", json!({"uid": uid, "how": "forward"}), "f");
    add("Open in Proton Mail", "open", json!(on_the_web(mail)), "o");
    if mail["file"] == true {
        add("Show Attachments", "push", json!({"page": "files", "path": screen["path"], "version": screen["version"], "uid": uid, "subject": titled(mail)}), "");
    }
    add("Write New E-mail", "push", json!({"page": "compose"}), "n");
    let read = mail["read"] == true;
    add(if read { "Mark as Unread" } else { "Mark as Read" }, "mark", json!({"uid": uid, "read": !read}), "u");
    if text(screen, "role") != "archive" && screen["archive"].is_string() {
        add("Archive", "archive", json!({"uid": uid}), "e");
    }
    // Bridge deletes for good in these two. In any other folder it would only lose the folder.
    ids.push(if ["trash", "drafts"].contains(&text(screen, "role")) {
        kit::danger(view, "Delete Permanently", "delete", json!({"uid": uid}))
    } else {
        kit::danger(view, "Move to Trash", "trash", json!({"uid": uid}))
    });
    ids.push(kit::copy(view, "Copy Subject", text(mail, "subject"), "Copied the subject"));
    ids.push(kit::copy(view, "Copy Sender Address", text(&mail["from"][0], "address"), "Copied the address"));
    ids.push(view.action("Copy E-mail as Markdown", "markdown", json!({"uid": uid})));
    ids.push(view.action("Open Original in Browser", "original", json!({"uid": uid})));
    ids
}

/// Stands in for real people and subjects, for showing the screen to somebody.
fn disguised(mail: &Value, index: usize) -> Value {
    let mut mail = mail.clone();
    let person = json!([{"name": format!("Sender {}", index + 1), "address": format!("sender{}@example.com", index + 1)}]);
    mail["subject"] = json!(format!("Subject {}", index + 1));
    mail["from"] = person.clone();
    mail["to"] = person;
    mail["cc"] = json!([]);
    mail
}

fn draw_mails(screen: &Value, view: &mut View) -> Page {
    let (name, filter) = (text(screen, "name"), text(screen, "filter"));
    let preview = screen["preview"] == true;
    let demo = screen["demo"] == true;
    let today = Local::now().date_naive();
    let mut children = vec![];
    let folders = kit::array(&screen["folders"]);
    if text(screen, "query").is_empty() && !folders.is_empty() {
        children.push(ui::section("Folders", folders.iter().map(|folder| folder_row(folder, screen, view)).collect()));
    }
    let mails = kit::array(&screen["mails"]);
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for (index, mail) in mails.iter().enumerate() {
        let mail = if demo { disguised(mail, index) } else { mail.clone() };
        let mut actions = mail_actions(&mail, screen, view);
        actions.push(view.action(if preview { "Hide Preview" } else { "Show Preview" }, "preview", Value::Null));
        kit::key(view, "d");
        actions.push(view.action("Show Mailboxes", "push", json!({"page": "mailboxes", "preview": preview})));
        actions.push(view.action(if demo { "Show Real Names" } else { "Hide Names for a Demo" }, "demo", Value::Null));
        actions.push(kit::refresh(view));
        let group = heading(text(&mail, "date"), today);
        let date = kit::moment(text(&mail, "date"), if group == "Today" || group == "Yesterday" { "%H:%M" } else { "%-d %b" });
        let mut accessories = if preview { vec![] } else { vec![kit::note(date)] };
        if mail["file"] == true {
            accessories.insert(0, kit::note("📎"));
        }
        let uid = kit::id(&mail["uid"]);
        let sender = person(&mail["from"][0]);
        let icon = if mail["read"] == true { kit::icon("circle", "secondary") } else { kit::icon("circle-filled", "blue") };
        let mut row = Row { id: &uid, title: &titled(&mail), subtitle: if sender.is_empty() { "Unknown sender" } else { &sender }, icon, accessories, actions, ..Row::default() }.build();
        if preview {
            let known = screen["previews"][uid.as_str()].as_str();
            let markdown = match known {
                _ if demo => "The text is hidden.",
                Some("") => "*This e-mail has no text.*",
                Some(markdown) => markdown,
                None => "*Open the e-mail to read it.*",
            };
            let facts = [("From", full(&mail["from"])), ("To", full(&mail["to"])), ("Cc", full(&mail["cc"])), ("Date", kit::moment(text(&mail, "date"), "%-d %b %Y, %H:%M"))];
            kit::aside(&mut row, markdown, &facts);
        }
        match groups.iter_mut().find(|known| known.0 == group) {
            Some(known) => known.1.push(row),
            None => groups.push((group, vec![row])),
        }
    }
    if mails.is_empty() {
        let hint = if text(screen, "query").is_empty() && filter == "all" { "This folder has no e-mails." } else { "Try other words or another filter." };
        let actions = vec![view.action("Show Mailboxes", "push", json!({"page": "mailboxes", "preview": preview})), view.action("Write New E-mail", "push", json!({"page": "compose"})), kit::refresh(view)];
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No E-mails", hint, &actions));
        } else {
            children.push(Row { id: "empty", title: "No E-mails", subtitle: hint, actions, ..Row::default() }.build());
        }
    }
    children.extend(groups.into_iter().map(|(title, rows)| ui::section(&title, rows)));
    let choices = view.dropdown("Filter", filter, "filter", FILTERS.iter().copied());
    let props = json!({"searchBarPlaceholder": "Search by subject or sender", "searchBarAccessory": choices, "isShowingDetail": preview && !mails.is_empty()});
    Page::new(name, kit::list(children, props))
}

/// The e-mail with a head of its own, for reading and for copying.
fn sheet(mail: &Value, markdown: &str) -> String {
    let mut head = vec![format!("# {}", ui::escape_markdown(&titled(mail))), String::new()];
    let facts = [("From", full(&mail["from"])), ("To", full(&mail["to"])), ("Cc", full(&mail["cc"])), ("Date", kit::moment(text(mail, "date"), "%A, %-d %b %Y, %H:%M"))];
    head.extend(facts.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("**{name}:** {}  ", ui::escape_markdown(value))));
    format!("{}\n\n---\n\n{}", head.join("\n"), if markdown.is_empty() { "*This e-mail has no text.*" } else { markdown })
}

fn draw_mail(screen: &Value, view: &mut View) -> Page {
    let mail = &screen["mail"];
    let mut ids = mail_actions(mail, screen, view);
    ids.push(kit::copy(view, "Copy Text", text(screen, "plain"), "Copied the text"));
    ids.push(kit::refresh(view));
    Page::new(titled(mail), kit::detail(&sheet(mail, text(screen, "markdown")), &[], ids))
}

fn draw_files(screen: &Value, view: &mut View) -> Page {
    let files = kit::array(&screen["files"]);
    let mut rows = vec![];
    for (index, file) in files.iter().enumerate() {
        let mut actions = vec![view.action("Save to Downloads", "save", json!(index))];
        if files.len() > 1 {
            actions.push(view.action("Save All to Downloads", "save", Value::Null));
        }
        let accessories = vec![kit::note(text(file, "kind").to_uppercase())];
        let subtitle = size(file["bytes"].as_u64().unwrap_or(0));
        rows.push(Row { id: &format!("{index}"), title: text(file, "name"), subtitle: &subtitle, icon: kit::icon("clip", "secondary"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Attachments", "This e-mail has no files.", &[]));
    }
    Page::new(format!("Attachments: {}", text(screen, "subject")), kit::list(rows, json!({"searchBarPlaceholder": "Find a file"})))
}

fn draw_compose(screen: &Value, view: &mut View, markdown: bool) -> Page {
    let filled = |name: &str| json!(text(screen, name));
    let hint = if markdown { "Markdown is allowed" } else { "" };
    let mut fields = vec![
        kit::field("TextField", "to", "To", screen, filled("to"), json!({"placeholder": "ann@example.com, Bob <bob@example.com>"})),
        kit::field("TextField", "cc", "Cc", screen, filled("cc"), json!({})),
        kit::field("TextField", "bcc", "Bcc", screen, json!(""), json!({})),
        kit::field("TextField", "subject", "Subject", screen, filled("subject"), json!({})),
        kit::field("TextArea", "body", "Message", screen, filled("body"), json!({"placeholder": hint})),
    ];
    if screen["file"] == true {
        fields.push(kit::describe("Attachments", "The files of the original are not sent along. Use Proton Mail to forward them."));
    }
    let title = match text(screen, "how") {
        "reply" => "Reply",
        "reply-all" => "Reply All",
        "forward" => "Forward",
        _ => "New E-mail",
    };
    let actions = vec![view.submit("Send…", "send", Value::Null)];
    Page::new(title, kit::form(fields, actions))
}

impl App for Proton<'_> {
    fn home(&self, _payload: &Value) -> Value {
        let preview = self.on("showPreview");
        if self.command == "compose-email" {
            json!({"page": "compose", "root": true})
        } else if text(self.preferences, "openOn") == "mailboxes" {
            json!({"page": "mailboxes", "preview": preview})
        } else {
            mails_screen("INBOX", "Inbox", "all", preview)
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "page") {
            "mailboxes" => {
                let account = self.account()?;
                Self::load_mailboxes(&account, screen).await.map_err(|trouble| account.server.fault(trouble))
            }
            "mails" => {
                let account = self.account()?;
                self.load_mails(&account, screen).await.map_err(|trouble| account.server.fault(trouble))
            }
            "mail" => {
                let raw = self.message(screen, &screen["mail"]["uid"], READABLE).await?;
                let body = body::read(&raw);
                screen["markdown"] = json!(body.markdown(self.on("loadRemoteImages")));
                screen["plain"] = json!(body.plain());
                Ok(())
            }
            "files" => {
                let raw = self.message(screen, &screen["uid"], WHOLE).await?;
                let files = body::files(&raw).into_iter().map(|file| json!({"name": file.name, "kind": file.kind, "bytes": file.bytes}));
                screen["files"] = files.collect();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "page") {
            "mailboxes" => draw_mailboxes(screen, view),
            "mail" => draw_mail(screen, view),
            "files" => draw_files(screen, view),
            "compose" => draw_compose(screen, view, text(self.preferences, "composeFormat") != "plaintext"),
            _ => draw_mails(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "expand" => {
                let mail = find(screen, &data["uid"])?;
                Ok(After::Push(json!({
                    "page": "mail", "mail": mail, "path": screen["path"], "version": screen["version"], "role": screen["role"], "trash": screen["trash"], "archive": screen["archive"],
                })))
            }
            "mark" | "archive" | "trash" | "delete" => self.manage(ctx, verb, &data, screen).await,
            "respond" => self.respond(&data, screen).await,
            "send" => self.send(ctx, payload, screen).await,
            "save" => self.save(&data, screen).await,
            "original" => self.open_original(ctx, &data, screen).await,
            "markdown" => {
                let mail = find(screen, &data["uid"])?;
                let raw = self.message(screen, &mail["uid"], READABLE).await?;
                let markdown = sheet(&mail, &body::read(&raw).markdown(self.on("loadRemoteImages")));
                ui::checked(sdk::copy(ctx, &markdown).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Copied as Markdown".into(), titled(&mail)))
            }
            "filter" => {
                let wanted = &payload["formValues"]["value"];
                screen["filter"] = json!(FILTERS.iter().find(|filter| *wanted == filter.0).unwrap_or(&FILTERS[0]).0);
                Ok(After::Reload)
            }
            "preview" => {
                let on = screen["preview"] != true;
                screen["preview"] = json!(on);
                Ok(if on { After::Reload } else { After::Redraw })
            }
            "demo" => {
                screen["demo"] = json!(screen["demo"] != true);
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Proton { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail() -> Value {
        json!({
            "uid": 5, "subject": "Lunch", "date": "2026-03-05T12:00:00+00:00", "message": "<1@x.example>", "references": "<0@x.example>", "file": true, "reply": [],
            "from": [{"name": "Ann", "address": "ann@x.example"}], "to": [{"name": "", "address": "Me@x.example"}, {"name": "Bob", "address": "bob@x.example"}],
            "cc": [{"name": "", "address": "ANN@x.example"}, {"name": "", "address": "cat@x.example"}],
        })
    }

    #[test]
    fn answers_go_to_the_right_people() {
        let reply = answer(&mail(), "reply", "Hi\n\nthere", "me@x.example");
        assert_eq!((&reply["to"], &reply["cc"], &reply["subject"]), (&json!("ann@x.example"), &json!(""), &json!("Re: Lunch")));
        assert!(reply["body"].as_str().unwrap().ends_with("Ann wrote:\n> Hi\n>\n> there"), "{reply}");
        let all = answer(&mail(), "reply-all", "", "me@x.example");
        assert_eq!((&all["to"], &all["cc"], &all["message"]), (&json!("ann@x.example, bob@x.example"), &json!("cat@x.example"), &json!("<1@x.example>")));
        let forward = answer(&mail(), "forward", "Hi", "me@x.example");
        assert_eq!((&forward["to"], &forward["message"], &forward["file"]), (&json!(""), &json!(""), &json!(true)));
        assert!(forward["body"].as_str().unwrap().contains("From: Ann <ann@x.example>\nDate: "));
        let mut own = mail();
        own["reply"] = json!([{"name": "", "address": "list@x.example"}]);
        own["subject"] = json!("RE: Lunch");
        let reply = answer(&own, "reply", "", "me@x.example");
        assert_eq!((&reply["to"], &reply["subject"]), (&json!("list@x.example"), &json!("RE: Lunch")));
        // A note to oneself can be answered too.
        let mut note = mail();
        (note["from"], note["to"], note["cc"]) = (json!([{"address": "me@x.example"}]), json!([]), json!([]));
        assert_eq!(answer(&note, "reply-all", "", "me@x.example")["to"], "me@x.example");
    }

    #[test]
    fn headings_follow_the_calendar() {
        let today = Local::now().date_naive();
        let at = |days| (Local::now() - chrono::TimeDelta::days(days)).to_rfc3339();
        assert_eq!((heading(&at(0), today), heading(&at(1), today)), ("Today".into(), "Yesterday".into()));
        assert_eq!((heading("2020-02-15T12:00:00+00:00", today), heading("", today)), ("February 2020".into(), "Without a Date".into()));
    }

    #[test]
    fn web_addresses_are_safe() {
        assert_eq!(on_the_web(&json!({"proton": "ab==/x"})), "https://mail.proton.me/u/0/almost-all-mail/ab%3D%3D%2Fx");
        assert_eq!(on_the_web(&json!({"proton": "", "subject": "a & b"})), "https://mail.proton.me/u/0/almost-all-mail#keyword=a%20%26%20b");
    }

    #[test]
    fn settings_are_checked() {
        let with = |preferences: Value| Proton { command: "list-emails", preferences: &preferences }.account().map_err(|fault| fault.title);
        assert_eq!(with(json!({"username": "a@b.example"})).unwrap_err(), "Sign-In Missing");
        assert_eq!(with(json!({"username": "a@b.example", "password": "x", "imapPort": "70000"})).unwrap_err(), "Check the Settings");
        let account = with(json!({"username": " a@b.example ", "password": " x", "imapHost": "[::1]", "imapPort": ""})).unwrap();
        assert_eq!((account.server.host.as_str(), account.server.port, account.username.as_str(), account.password.as_str()), ("::1", 1143, "a@b.example", " x"));
    }

    #[tokio::test]
    async fn saving_replaces_nothing() {
        let folder = tempfile::tempdir().unwrap();
        for expected in ["a.txt", "a (1).txt", "a (2).txt"] {
            let file = save_new(folder.path().into(), "a.txt".into(), b"x".to_vec()).await.unwrap();
            assert_eq!(file.file_name().unwrap(), expected);
        }
        let own = own_folder(folder.path()).await.unwrap();
        assert!(own.is_dir() && own != own_folder(folder.path()).await.unwrap());
        let page = write_private(folder.path(), "p.html", b"x").unwrap();
        remove_old(folder.path());
        assert!(page.is_file());
    }
}
