//! E-mail lists, search, threads, folders and what can be done with an e-mail.
use super::{brief, cli, compose, expect, full_time, name, names, or, saved, typed_time, words, written, Spark};
use crate::kit::{self, text, After, Fault, Page, Row, View};
use chrono::{DateTime, Datelike, Days, Local, NaiveTime, TimeDelta, Timelike, Weekday};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// Id, title and filter of the views of the inbox.
const VIEWS: [(&str, &str, &str); 10] = [
    ("inbox", "Inbox", ""),
    ("unread", "Unread", "is:unread"),
    ("priority", "Priority", "category:priority"),
    ("people", "People", "category:personal"),
    ("invitations", "Invitations", "category:invitation"),
    ("notifications", "Notifications", "category:notification"),
    ("newsletters", "Newsletters", "category:newsletter"),
    ("pinned", "Pinned", "is:pinned"),
    ("assigned", "Assigned to Me", "assigned_to:me"),
    ("new-senders", "New Senders", ""),
];
const PAGE: &str = "50";
/// Rows of one list. Each has many actions, and the app limits the size of a view.
const MOST: usize = 300;
/// What `search <topic>` returns at most.
const TOPIC: usize = 20;
const OPERATORS: [&str; 13] = [
    "from", "to", "cc", "subject", "before", "after", "newer_than", "older_than", "has", "is", "category", "assigned_to", "assigned_by",
];
/// Attachments that start something when opened. They are only shown in their folder.
const PROGRAMS: [&str; 28] = [
    "exe", "msi", "msix", "bat", "cmd", "com", "scr", "pif", "js", "jse", "vbs", "vbe", "wsf", "hta", "ps1", "lnk", "url", "reg", "jar", "iso", "app", "command", "pkg",
    "dmg", "sh", "terminal", "workflow", "scpt",
];

pub fn view_ids() -> [&'static str; 10] {
    VIEWS.map(|view| view.0)
}

/// A screen with the e-mails that `args` asks for.
pub fn list(args: &[String], title: &str) -> Value {
    json!({"page": "emails", "args": args, "title": title})
}

fn slim(mail: &Value) -> Option<Value> {
    let id = kit::id(&mail["id"]);
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "from": mail["from"][0], "subject": ui::clean_line(text(mail, "subject"), 300), "date": mail["date"], "flags": mail["flags"],
            "comment": mail["is_comment"] == true, "account": mail["account"],
        })
    })
}

fn flagged(mail: &Value, flag: &str) -> bool {
    kit::array(&mail["flags"]).iter().any(|known| known == flag)
}

/// The free words, the filter and the folder in what was typed into the search field.
#[derive(Debug, Default, PartialEq)]
struct Query {
    topic: String,
    filter: String,
    folder: String,
}

fn split(raw: &str) -> Query {
    let (mut parts, mut part, mut quoted) = (vec![], String::new(), false);
    for (at, c) in raw.char_indices() {
        if quoted {
            quoted = c != '"';
        } else if c.is_whitespace() {
            parts.push(std::mem::take(&mut part));
            continue;
        } else if c == '"' && part.ends_with(':') {
            quoted = raw[at + 1..].contains('"');
        }
        part.push(c);
    }
    parts.push(part);
    let (mut topic, mut filter, mut query) = (vec![], vec![], Query::default());
    for part in parts.into_iter().filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once(':').unwrap_or(("", ""));
        if name.eq_ignore_ascii_case("in") {
            if query.folder.is_empty() {
                let mut letters = value.chars();
                query.folder = letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters.flat_map(char::to_lowercase)).collect());
            }
        } else if OPERATORS.contains(&name) || name == "filename" {
            // Without a value the operator is still being typed.
            if !value.is_empty() {
                filter.push(part);
            }
        } else {
            topic.push(part);
        }
    }
    query.topic = cli::plain(&topic.join(" "));
    query.filter = filter.join(" ");
    query
}

impl Query {
    fn ready(&self) -> bool {
        self.topic.chars().count() >= 2 || !self.filter.is_empty() || !self.folder.is_empty()
    }

    fn args(&self) -> Vec<String> {
        let mut args = if !self.topic.is_empty() {
            let mut args = vec!["search".to_owned(), self.topic.clone()];
            if !self.folder.is_empty() {
                args.push(cli::option("in", &self.folder));
            }
            args
        } else if self.folder.is_empty() {
            words(&["search", "--page-size", PAGE])
        } else {
            words(&["emails", &cli::plain(&self.folder), "--page-size", PAGE])
        };
        if !self.filter.is_empty() {
            args.push(cli::option("filter", &self.filter));
        }
        args
    }
}

fn presets(now: DateTime<Local>) -> Vec<(&'static str, String, String)> {
    let morning = |days: u64| super::local(now.date_naive().checked_add_days(Days::new(days))?.and_time(NaiveTime::from_hms_opt(9, 0, 0)?));
    let ahead = |weekday: Weekday| {
        let days = (7 + weekday.num_days_from_monday() - now.weekday().num_days_from_monday()) % 7;
        morning(u64::from(if days == 0 { 7 } else { days }))
    };
    let later = now.checked_add_signed(TimeDelta::hours(3)).filter(|at| at.date_naive() == now.date_naive() && at.hour() < 20);
    [("later", "Later Today", later), ("tomorrow", "Tomorrow", morning(1)), ("weekend", "This Weekend", ahead(Weekday::Sat)), ("week", "Next Week", ahead(Weekday::Mon))]
        .into_iter()
        .filter_map(|(id, title, at)| at.map(|at| (id, format!("{title} — {}", at.format("%a %-d %b, %H:%M")), written(at))))
        .collect()
}

impl Spark<'_> {
    pub async fn load_emails(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let mut args: Vec<String> = kit::array(&screen["args"]).iter().filter_map(|arg| Some(arg.as_str()?.to_owned())).collect();
        if screen["inbox"] == true {
            if screen["view"].is_null() {
                screen["view"] = saved(ctx, "inbox").await;
            }
            let view = VIEWS.iter().find(|view| screen["view"] == view.0).unwrap_or(&VIEWS[0]);
            screen["view"] = json!(view.0);
            args = words(&["emails"]);
            if view.0 == "new-senders" {
                args.push("--new-senders".into());
            } else if !view.2.is_empty() {
                args.push(cli::option("filter", view.2));
            }
        }
        let appending = screen["appending"] == true;
        let page = if appending { screen["at"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        args.extend(words(&["--page", &page.to_string(), "--page-size", PAGE]));
        let answer = self.ask(&args).await?;
        let mut mails: Vec<Value> = if appending { kit::array(&screen["emails"]).to_vec() } else { vec![] };
        for mail in expect(&answer, "emails")?.iter().filter_map(slim) {
            // New mail moves the pages, so an e-mail can come twice.
            if !mails.iter().any(|known| known["id"] == mail["id"]) {
                mails.push(mail);
            }
        }
        mails.truncate(MOST);
        screen["more"] = json!(mails.len() < MOST && page < answer["page"]["total_pages"].as_u64().unwrap_or(1));
        screen["emails"] = json!(mails);
        screen["at"] = json!(page);
        screen["waiting"] = answer["new_sender_count"].clone();
        Ok(())
    }

    pub async fn load_search(&self, screen: &mut Value) -> Result<(), Fault> {
        let query = split(text(screen, "query"));
        screen["emails"] = json!([]);
        screen["ready"] = json!(query.ready());
        if !query.ready() {
            return Ok(());
        }
        if screen["searching"] == true {
            // Typing goes on: only the last text is worth starting Spark's program for.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let answer = self.ask(&query.args()).await?;
        let topic = !query.topic.is_empty();
        let found = expect(&answer, if topic { "matches" } else { "emails" })?;
        let mails: Vec<Value> = found.iter().filter(|mail| mail["outside_plan_range"] != true).filter_map(slim).collect();
        let mut note = String::new();
        if topic && answer["semantic_available"] == false {
            note = "Matches by keyword only".into();
        }
        if topic && found.len() >= TOPIC {
            note = format!("The best {TOPIC} matches{}", if note.is_empty() { "" } else { ", by keyword only" });
        } else if !topic && answer["page"]["total_pages"].as_u64().unwrap_or(1) > 1 {
            note = format!("The first {PAGE} matches. Add a filter to see others.");
        }
        let plan = ui::clean_line(text(&answer, "plan_limitation_message"), 200);
        screen["note"] = json!(if plan.is_empty() { note } else { plan });
        screen["emails"] = json!(mails);
        Ok(())
    }

    pub async fn load_thread(&self, screen: &mut Value) -> Result<(), Fault> {
        let answer = self.ask(&words(&["thread", text(screen, "id")])).await?;
        expect(&answer, "messages")?;
        screen["thread"] = answer;
        Ok(())
    }

    pub async fn load_folders(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["scope"].is_null() {
            screen["scope"] = saved(ctx, "folders").await;
        }
        let answer = self.ask(&words(&["folders"])).await?;
        screen["sections"] = json!(expect(&answer, "sections")?);
        Ok(())
    }

    pub async fn change_mail(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (action, id, subject) = (text(data, "do"), text(data, "id"), text(data, "subject").to_owned());
        if action == "moveToTrash" && !kit::confirm(ctx, "Move to Trash?", &or(subject.clone(), "This e-mail has no subject."), "Move to Trash").await? {
            return Ok(After::Stay);
        }
        let answer = self.ask(&words(&["action", action, id])).await?;
        let mut said = text(data, "said").to_owned();
        if let Some(message) = cli::held(&answer) {
            said = message;
        } else {
            cli::outcome(&answer, "messages")?;
        }
        let gone = matches!(action, "archive" | "markAsDone" | "moveToTrash");
        if text(screen, "page") == "thread" {
            return Ok(if gone { After::Done(said, subject) } else { After::Changed(said, subject) });
        }
        // The list is changed here instead of being fetched again, which takes Spark a second.
        let (flag, on) = match action {
            "markAsUnseen" => ("unread", true),
            "markAsSeen" => ("unread", false),
            "pin" => ("starred", true),
            _ => ("starred", false),
        };
        let mails = kit::array(&screen["emails"]).iter().filter(|mail| !gone || text(mail, "id") != id).map(|mail| {
            let mut mail = mail.clone();
            if !gone && text(&mail, "id") == id {
                let mut flags: Vec<Value> = kit::array(&mail["flags"]).iter().filter(|known| *known != flag).cloned().collect();
                flags.extend(on.then(|| json!(flag)));
                mail["flags"] = json!(flags);
            }
            mail
        });
        let mails: Vec<Value> = mails.collect();
        screen["emails"] = json!(mails);
        Ok(After::Said(said, subject))
    }

    pub async fn snooze(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let preset = presets(Local::now()).into_iter().find(|(id, ..)| form["until"] == *id);
        let until = match preset {
            Some((.., at)) => at,
            None => match typed_time(text(form, "time")) {
                Some(at) if at > Local::now() => written(at),
                Some(_) => return Err(kit::invalid(screen, payload, &[("time", "This time has passed".into())])),
                None => return Err(kit::invalid(screen, payload, &[("time", "Write the time as 2026-01-31 14:30".into())])),
            },
        };
        let mut args = words(&["action", "snooze", text(screen, "id")]);
        args.push(cli::option("date", &until));
        kit::typed(screen, payload);
        cli::outcome(&self.ask(&args).await?, "messages")?;
        Ok(After::Done("Snoozed".into(), format!("until {}", full_time(&until))))
    }

    pub async fn open_attachment(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let answer = cli::run(self.preferences, &words(&["attachment", text(data, "id")]), 120).await?;
        let path = std::path::PathBuf::from(text(&answer, "path"));
        if !path.is_absolute() || !tokio::fs::metadata(&path).await.is_ok_and(|file| file.is_file()) {
            return Err(Fault::titled("Not Opened", "Spark did not download this attachment. Open the e-mail in Spark instead."));
        }
        let risky = path.extension().is_none_or(|kind| PROGRAMS.iter().any(|known| kind.eq_ignore_ascii_case(known)));
        let place = path.to_string_lossy();
        let reply = if risky { ctx.host("host.shell.reveal", json!({"path": place})).await? } else { tezbar_extension_sdk::open(ctx, &place).await? };
        ui::checked(reply, "No program could open this attachment")?;
        Ok(if risky { After::Said("Shown in Its Folder".into(), "Files that can start a program are not opened from here.".into()) } else { After::Stay })
    }
}

/// What can be done with an e-mail, in a list and in its thread. `kind` is the view of the inbox.
fn mail_actions(mail: &Value, kind: &str, inside: bool, view: &mut View) -> Vec<String> {
    let (id, subject) = (text(mail, "id"), text(mail, "subject"));
    let sender = ui::clean_line(text(&mail["from"], "email"), 300);
    let about = |action: &str, said: &str| json!({"do": action, "id": id, "subject": subject, "said": said});
    let mut ids = vec![];
    if !inside {
        ids.push(view.action("Open Thread", "push", json!({"page": "thread", "id": id})));
    }
    ids.push(view.action("Open in Spark", "in-spark", json!({"id": id, "link": mail["link"]})));
    kit::key(view, "o");
    if kind == "invitations" {
        for (title, answer) in [("Accept", "accept"), ("Maybe", "maybe"), ("Decline", "decline")] {
            ids.push(view.action(title, "rsvp", json!({"id": id, "answer": answer, "title": subject})));
        }
    }
    if kind == "new-senders" && !sender.is_empty() {
        ids.push(view.action("Accept Sender", "contact", json!({"do": "acceptContact", "email": sender, "said": "Sender Accepted"})));
        ids.push(kit::danger(view, "Block Sender", "contact", json!({"do": "blockContact", "email": sender, "said": "Sender Blocked"})));
    }
    for (title, how) in [("Reply", "reply-to"), ("Reply All", "reply-all"), ("Forward", "forward")] {
        ids.push(view.action(title, "push", compose::answer(how, id, subject)));
    }
    ids.push(view.action("Archive", "mail", about("archive", "Archived")));
    kit::key(view, "e");
    ids.push(view.action("Mark as Done", "mail", about("markAsDone", "Marked as Done")));
    ids.push(if flagged(mail, "unread") {
        view.action("Mark as Read", "mail", about("markAsSeen", "Marked as Read"))
    } else {
        view.action("Mark as Unread", "mail", about("markAsUnseen", "Marked as Unread"))
    });
    ids.push(view.action("Snooze…", "push", json!({"page": "snooze", "id": id, "subject": subject})));
    kit::key(view, "d");
    ids.push(if flagged(mail, "starred") { view.action("Unpin", "mail", about("unpin", "Unpinned")) } else { view.action("Pin", "mail", about("pin", "Pinned")) });
    ids.push(kit::danger(view, "Move to Trash", "mail", about("moveToTrash", "Moved to Trash")));
    if !sender.is_empty() {
        ids.push(view.action("Show Sender", "push", json!({"page": "contact", "email": sender})));
        kit::key(view, "i");
        ids.push(kit::copy(view, "Copy Sender Address", &sender, "Copied the address"));
    }
    ids.push(kit::copy(view, "Copy Subject", subject, "Copied the subject"));
    ids.push(kit::copy(view, "Copy Message ID", id, "Copied the ID"));
    ids.push(kit::refresh(view));
    ids
}

fn rows(screen: &Value, kind: &str, view: &mut View) -> Vec<Value> {
    let mut rows = vec![];
    for mail in kit::array(&screen["emails"]) {
        let (sender, address) = (or(name(&mail["from"]), "Unknown sender"), text(&mail["from"], "email"));
        let mut accessories = vec![];
        for (flag, title) in [("draft", "Draft"), ("snoozed", "Snoozed"), ("starred", "Pinned"), ("replied", "Replied"), ("attachment", "📎")] {
            if flagged(mail, flag) {
                accessories.push(kit::note(title));
            }
        }
        if mail["comment"] == true {
            accessories.push(kit::note("Comment"));
        }
        accessories.push(kit::note(brief(text(mail, "date"))));
        rows.push(
            Row {
                id: text(mail, "id"),
                title: &sender,
                subtitle: &or(text(mail, "subject").to_owned(), "No subject"),
                icon: if flagged(mail, "unread") { kit::icon("circle-filled", "blue") } else { kit::icon("envelope", "secondary") },
                accessories,
                keywords: vec![text(mail, "subject").to_owned(), address.to_owned(), text(mail, "account").to_owned()],
                actions: mail_actions(mail, kind, false, view),
            }
            .build(),
        );
    }
    rows
}

pub fn draw_emails(screen: &Value, view: &mut View) -> Page {
    let inbox = screen["inbox"] == true;
    let kind = if inbox { text(screen, "view") } else { "" };
    let shown = VIEWS.iter().find(|known| known.0 == kind).map_or(text(screen, "title"), |known| known.1);
    let mut children = vec![];
    let waiting = screen["waiting"].as_u64().unwrap_or(0);
    if kind == "inbox" && waiting > 0 {
        let title = format!("{waiting} new {}", if waiting == 1 { "sender" } else { "senders" });
        let list = json!({"page": "emails", "inbox": true, "view": "new-senders"});
        let actions = vec![view.action("Review New Senders", "push", list)];
        children.push(Row { id: "new-senders", title: &title, subtitle: "Waiting for your decision", icon: kit::icon("person", "orange"), actions, ..Row::default() }.build());
    }
    children.extend(rows(screen, kind, view));
    if children.is_empty() {
        let title = if kind == "inbox" { "The Inbox Is Empty".to_owned() } else { "No E-mails".to_owned() };
        let ids = [kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", &title, shown, &ids));
    }
    let mut props = json!({"searchBarPlaceholder": "Filter by sender or subject"});
    if inbox {
        props["searchBarAccessory"] = view.dropdown("View", kind, "view", VIEWS.iter().map(|known| (known.0, known.1)));
    }
    Page::new(shown, kit::list(children, props))
}

pub fn draw_search(screen: &Value, view: &mut View) -> Page {
    let mut children = rows(screen, "", view);
    if children.is_empty() {
        let (title, hint) = if screen["ready"] != true {
            ("Search All Mail", "Words find e-mails by meaning. Filters: from: to: subject: in: has:attachment is:unread before: after: newer_than:7d")
        } else {
            ("Nothing Found", "Try other words or fewer filters.")
        };
        children.push(ui::empty("List.EmptyView", title, hint, &[]));
    } else if !text(screen, "note").is_empty() {
        children = vec![ui::section(text(screen, "note"), children)];
    }
    Page::new("Search Mail", kit::list(children, json!({"searchBarPlaceholder": "Words, from:, subject:, in:sent …"})))
}

fn size(bytes: &Value) -> String {
    let bytes = bytes.as_u64().unwrap_or(0);
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{} KB", bytes / 1024),
        _ => format!("{}.{} MB", bytes / 1_048_576, bytes % 1_048_576 * 10 / 1_048_576),
    }
}

pub fn draw_thread(screen: &Value, view: &mut View) -> Page {
    let thread = &screen["thread"];
    let messages = kit::array(&thread["messages"]);
    let subject = or(ui::clean_line(text(thread, "subject"), 300), "No subject");
    let mut parts = vec![format!("# {}", ui::escape_markdown(&subject))];
    for message in messages {
        let comment = text(message, "type") == "Chat Message";
        let mut head = format!("**{}**", ui::escape_markdown(&or(names(&message["from"]), "Unknown sender")));
        let to = names(&message["to"]);
        if comment {
            head += " · comment";
        } else if !to.is_empty() {
            head += &format!(" to {}", ui::escape_markdown(&ui::clean_line(&to, 200)));
        }
        let mut part = format!("{head} · {}\n\n{}", full_time(text(message, "date")), or(super::safe(text(message, "body").trim()), "*No text*"));
        for file in kit::array(&message["attachments"]).iter().take(50) {
            part += &format!("\n\n📎 {} · {}", ui::escape_markdown(&ui::clean_line(text(file, "name"), 200)), size(&file["size"]));
        }
        parts.push(part);
    }
    // An answer belongs to the newest e-mail, not to a comment of the team below it.
    let last = messages.iter().rev().find(|message| text(message, "type") != "Chat Message");
    let mail = json!({
        "id": last.map_or_else(|| text(screen, "id").to_owned(), |last| kit::id(&last["id"])), "subject": subject, "link": thread["link"],
        "from": last.map_or(Value::Null, |last| last["from"][0].clone()), "flags": last.map_or(Value::Null, |last| last["flags"].clone()),
    });
    let mut ids = mail_actions(&mail, "", true, view);
    let files = messages.iter().flat_map(|message| kit::array(&message["attachments"])).take(30);
    let files: Vec<String> = files.map(|file| view.action(&format!("Open {}", ui::clean_line(text(file, "name"), 80)), "attachment", json!({"id": kit::id(&file["id"])}))).collect();
    ids.splice(1..1, files);
    if !text(thread, "link").is_empty() {
        ids.push(kit::copy(view, "Copy Spark Link", text(thread, "link"), "Copied the link"));
    }
    let labels: Vec<&str> = kit::array(&thread["labels"]).iter().filter_map(Value::as_str).map(|label| label.rsplit(':').next().unwrap_or(label)).collect();
    let facts = [("Labels", labels.join(", ")), ("Assigned To", names(&thread["assigned_to"])), ("Shared With", names(&thread["shared_with"]))];
    Page::new(&*subject, kit::detail(&parts.join("\n\n---\n\n"), &facts, ids))
}

pub fn draw_snooze(screen: &Value, view: &mut View) -> Page {
    let presets = presets(Local::now());
    let mut options: Vec<Value> = presets.iter().map(|(id, title, _)| json!([id, title])).collect();
    options.push(json!(["own", "At the Time Below"]));
    let first = presets.first().map_or("own", |preset| preset.0);
    let fields = vec![
        kit::describe("E-mail", &or(text(screen, "subject").to_owned(), "No subject")),
        kit::field("Dropdown", "until", "Until", screen, json!(first), json!({"options": options})),
        kit::field("TextField", "time", "Time", screen, json!(""), json!({"placeholder": "2026-01-31 14:30"})),
    ];
    let actions = vec![view.submit("Snooze", "snooze", Value::Null)];
    Page::new("Snooze", kit::form(fields, actions))
}

pub fn draw_folders(screen: &Value, view: &mut View) -> Page {
    let heading = |section: &Value| if text(section, "kind") == "unified" { "All Accounts".to_owned() } else { ui::clean_line(text(section, "email"), 200) };
    let key = |section: &Value| if text(section, "kind") == "unified" { "unified".to_owned() } else { format!("{}:{}", text(section, "kind"), text(section, "email")) };
    let sections = kit::array(&screen["sections"]);
    let mut scope = text(screen, "scope");
    if !sections.iter().any(|section| key(section) == scope) {
        scope = "all";
    }
    let (mut children, mut count) = (vec![], 0);
    for section in sections.iter().filter(|section| scope == "all" || key(section) == scope) {
        let title = heading(section);
        let unified = text(section, "kind") == "unified";
        let mut rows = vec![];
        for folder in kit::array(&section["folders"]) {
            let (name, id) = (ui::clean_line(text(folder, "name"), 200), text(folder, "identifier"));
            if id.is_empty() || count >= 1500 {
                continue;
            }
            count += 1;
            let place = if unified { name.clone() } else { format!("{name} — {title}") };
            let actions = vec![
                view.action("Open Folder", "push", list(&words(&["emails", &cli::plain(id)]), &place)),
                kit::copy(view, "Copy Folder ID", id, "Copied the ID"),
                kit::refresh(view),
            ];
            let mails = folder["message_count"].as_u64().map(|n| n.to_string()).unwrap_or_default();
            let row_id = format!("{}/{id}", key(section));
            let row = Row { id: &row_id, title: &name, icon: kit::icon("folder", "secondary"), accessories: vec![kit::note(mails)], keywords: vec![title.clone()], actions, ..Row::default() };
            rows.push(row.build());
        }
        let kind = if text(section, "kind") == "shared_inbox" { " · shared inbox" } else { "" };
        children.push(ui::section(&format!("{title}{kind}"), rows));
    }
    if count == 0 {
        let ids = [kit::refresh(view)];
        children = vec![ui::empty("List.EmptyView", "No Folders", "Spark shows no folder for this account.", &ids)];
    }
    let options: Vec<(String, String)> = std::iter::once(("all".to_owned(), "Everything".to_owned())).chain(sections.iter().map(|section| (key(section), heading(section)))).collect();
    let choices = view.dropdown("Account", scope, "scope", options.iter().map(|(id, title)| (id.as_str(), title.as_str())));
    Page::new("Folders", kit::list(children, json!({"searchBarPlaceholder": "Find a folder", "searchBarAccessory": choices})))
}

pub fn draw_codes(screen: &Value, view: &mut View, pastes: bool) -> Page {
    let mut rows = vec![];
    for (index, entry) in kit::array(&screen["codes"]).iter().enumerate() {
        let code = text(entry, "code");
        let sender = or(name(&entry["from"][0]), "Unknown sender");
        let context = or(text(entry, "context").to_owned(), text(entry, "subject"));
        let (paste, copy) = (view.action("Paste Code", "paste", code), kit::copy(view, "Copy Code", code, "Copied the code"));
        let mut actions = if pastes { vec![paste, copy] } else { vec![copy, paste] };
        actions.push(view.action("Open Thread", "push", json!({"page": "thread", "id": kit::id(&entry["id"])})));
        actions.push(kit::refresh(view));
        let accessories = vec![kit::note(sender.clone()), kit::note(brief(text(entry, "date")))];
        rows.push(Row { id: &format!("{index}-{code}"), title: code, subtitle: &context, icon: kit::icon("key", "blue"), accessories, keywords: vec![sender], actions }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Codes", "No e-mail with a verification code arrived in the last 10 minutes.", &ids));
    }
    Page::new("Verification Codes", kit::list(rows, json!({"searchBarPlaceholder": "Filter codes"})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn search_text_is_split() {
        let query = split("budget from:alice@co.example subject:\"q3 plan\" in:SENT is: \"exact words\"");
        assert_eq!(query, Query { topic: "budget \"exact words\"".into(), filter: "from:alice@co.example subject:\"q3 plan\"".into(), folder: "Sent".into() });
        assert_eq!(query.args(), ["search", "budget \"exact words\"", "--in=Sent", "--filter=from:alice@co.example subject:\"q3 plan\""]);
        assert_eq!(split("is:unread").args(), ["search", "--page-size", "50", "--filter=is:unread"]);
        assert_eq!(split("in:архив").args(), ["emails", "Архив", "--page-size", "50"]);
        assert_eq!(split("--delete all").topic, "delete all");
        assert_eq!(split("subject:\"open").filter, "subject:\"open");
        for (typed, ready) in [("", false), ("я", false), ("на", true), ("from:", false), ("in:", false), ("https://a.example", true)] {
            assert_eq!(split(typed).ready(), ready, "{typed}");
        }
    }

    #[test]
    fn snoozing_offers_times_ahead() {
        let at = |day, hour| presets(Local.with_ymd_and_hms(2026, 6, day, hour, 10, 0).unwrap()).into_iter().map(|(id, _, time)| format!("{id} {time}")).collect::<Vec<_>>();
        // The 10th is a Wednesday, the 13th a Saturday, the 15th a Monday.
        assert_eq!(at(10, 9), ["later 2026-06-10T12:10", "tomorrow 2026-06-11T09:00", "weekend 2026-06-13T09:00", "week 2026-06-15T09:00"]);
        assert_eq!(at(13, 19), ["tomorrow 2026-06-14T09:00", "weekend 2026-06-20T09:00", "week 2026-06-15T09:00"]);
        assert_eq!(at(15, 23)[2], "week 2026-06-22T09:00");
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!((size(&json!(900)), size(&json!(2048)), size(&json!(1_572_864)), size(&Value::Null)), ("900 B".into(), "2 KB".into(), "1.5 MB".into(), "0 B".into()));
    }
}
