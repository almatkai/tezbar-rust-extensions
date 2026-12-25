//! Inkdrop: searches and creates notes through the local server of the Inkdrop app.
use crate::kit::{self, entered, entered_line, Panel, Step, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const PREVIEW: usize = 5000;
const QUICK_LOOK: usize = 40_000;
/// How much text pictures may add to a view; the app takes up to 2 MB.
const PICTURES: usize = 1_200_000;

const SORTS: [(&str, &str); 6] = [
    ("updatedAt-desc", "Updated (Newest)"),
    ("updatedAt-asc", "Updated (Oldest)"),
    ("createdAt-desc", "Created (Newest)"),
    ("createdAt-asc", "Created (Oldest)"),
    ("title-asc", "Title (A to Z)"),
    ("title-desc", "Title (Z to A)"),
];

const STATUSES: [(&str, &str); 5] = [("none", "None"), ("active", "Active"), ("onHold", "On Hold"), ("completed", "Completed"), ("dropped", "Dropped")];

fn colour(name: &str) -> &'static str {
    match name {
        "red" => "red",
        "orange" | "brown" => "orange",
        "yellow" => "yellow",
        "olive" | "green" => "green",
        "teal" | "blue" => "#3B82F6",
        "violet" | "purple" => "#8B5CF6",
        "pink" => "#D946EF",
        "black" => "primarytext",
        _ => "secondarytext",
    }
}

// ---- The server ----

struct Server {
    base: String,
    login: String,
}

impl Server {
    fn read(payload: &Value) -> Result<Self, String> {
        let of = |name| kit::preference(payload, name);
        let (address, port, user, password) = (of("address"), of("port"), of("username"), ui::text(&payload["preferences"], "password"));
        if address.is_empty() || port.is_empty() || user.is_empty() || password.is_empty() {
            return Err("In Inkdrop, switch on the local HTTP server under Preferences → API. Then enter its address, port, user name and password in the extension settings.".into());
        }
        let base = port.parse::<u16>().ok().and_then(|port| kit::server(&format!("http://{address}:{port}")));
        let base = base.ok_or("The address or the port of the Inkdrop server is not valid. Correct it in the extension settings.")?;
        Ok(Server { base, login: format!("Basic {}", STANDARD.encode(format!("{user}:{password}"))) })
    }

    async fn send(&self, request: Request) -> Result<Value, String> {
        let reply = request.header("Authorization", self.login.clone()).allow_http().send().await.map_err(|error| {
            if error.starts_with("Could not reach") { "Inkdrop does not answer. Check that the app is running and that its local server is switched on.".into() } else { error }
        })?;
        if reply.status == 401 {
            return Err("Inkdrop rejected the user name or the password. Check them in the extension settings.".into());
        }
        reply.success()?.json()
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        self.send(Request::get(format!("{}{path}", self.base)).limit(20 * 1024 * 1024)).await
    }

    async fn note(&self, id: &str) -> Result<Value, String> {
        let note = self.get(&format!("/{}", known(id)?)).await?;
        if note["_id"] == id { Ok(note) } else { Err("Inkdrop did not return that note".into()) }
    }

    /// Creates a note with an id chosen beforehand. When an answer was lost, that id tells whether
    /// the note was saved, so a second try never makes a second note.
    async fn save(&self, note: &Value) -> Result<(), String> {
        let post = |note: Value| self.send(Request::post(format!("{}/notes", self.base), note).timeout(20));
        let Err(reason) = post(note.clone()).await else { return Ok(()) };
        let Ok(there) = self.note(ui::text(note, "_id")).await else { return Err(reason) };
        if ["title", "body", "bookId", "tags", "status"].iter().all(|name| there[name] == note[name]) {
            return Ok(());
        }
        let (Some(mut changed), Some(revision)) = (note.as_object().cloned(), there["_rev"].as_str()) else { return Err(reason) };
        changed.insert("_rev".into(), json!(revision));
        post(Value::Object(changed)).await.map(|_| ())
    }
}

/// An id that is safe inside an address.
fn known(id: &str) -> Result<&str, String> {
    let (kind, rest) = id.split_once(':').unwrap_or_default();
    let clean = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let fits = matches!(kind, "note" | "file") && !rest.is_empty() && rest.len() <= 128 && rest.chars().all(clean);
    fits.then_some(id).ok_or_else(|| "Inkdrop returned an unknown kind of id".into())
}

fn link(id: &str) -> String {
    format!("inkdrop://note/{}", id.strip_prefix("note:").unwrap_or(id))
}

fn fresh_id() -> Result<String, String> {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 9];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    Ok(format!("note:{}", bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 64)])).collect::<String>()))
}

// ---- Text ----

/// Cuts a long note at the end of a line and closes a code block that was cut open.
fn cut(body: &str, most: usize) -> String {
    let Some((end, _)) = body.char_indices().nth(most) else { return body.to_owned() };
    let short = &body[..end];
    let short = short.rfind('\n').filter(|at| *at > 0).map_or(short, |at| &short[..at]);
    let open = short.lines().filter(|line| line.starts_with("```")).count() % 2 == 1;
    format!("{short}{}", if open { "\n```" } else { "" })
}

/// The pictures in a note, `inkdrop://file:…`.
fn pictures(body: &str) -> Vec<&str> {
    let mut found = vec![];
    for (at, start) in body.match_indices("inkdrop://file:") {
        let rest = &body[at + start.len()..];
        let end = rest.find(|c: char| c.is_whitespace() || c == ')').unwrap_or(rest.len());
        let id = &body[at + "inkdrop://".len()..at + start.len() + end];
        if known(id).is_ok() && !found.contains(&id) {
            found.push(id);
        }
    }
    found
}

fn picture(file: &Value) -> Option<String> {
    let content = &file["_attachments"]["index"];
    let (kind, data) = (ui::text(content, "content_type"), ui::text(content, "data"));
    let fits = kind.starts_with("image/") && kind.chars().all(|c| c.is_ascii_alphanumeric() || "/+.-".contains(c));
    let clean = !data.is_empty() && data.len() <= PICTURES && data.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    (fits && clean).then(|| format!("data:{kind};base64,{data}"))
}

/// Puts the pictures into the texts. One that is missing or too large stays a link, as in the original.
async fn illustrate(server: &Server, texts: &mut [String]) {
    static SEEN: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let mut ids: Vec<String> = vec![];
    for id in texts.iter().flat_map(|text| pictures(text)) {
        if ids.len() < 12 && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    let mut room = PICTURES;
    for id in ids {
        let seen = || SEEN.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let kept = seen().get(&id).cloned();
        let data = match kept {
            Some(data) => data,
            None => {
                let Some(data) = server.get(&format!("/{id}?attachments=true")).await.ok().and_then(|file| picture(&file)) else { continue };
                let mut seen = seen();
                if seen.len() >= 20 {
                    seen.clear();
                }
                seen.insert(id.clone(), data.clone());
                data
            }
        };
        let address = format!("inkdrop://{id}");
        for text in texts.iter_mut() {
            let times = text.matches(&address).count();
            if times > 0 && data.len().saturating_mul(times) <= room {
                room -= data.len() * times;
                *text = text.replace(&address, &data);
            }
        }
    }
}

fn days_ago(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        -1 => "tomorrow".into(),
        days if days < 0 => format!("in {} days", days.saturating_neg()),
        days => format!("{days} days ago"),
    }
}

fn when(millis: &Value, now: i64) -> String {
    let millis = millis.as_i64().unwrap_or_default();
    let Some(time) = Local.timestamp_millis_opt(millis).single().filter(|_| millis > 0) else { return String::new() };
    let days = now.saturating_sub(millis).saturating_add(43_200_000).div_euclid(86_400_000);
    format!("{} / {}", days_ago(days), time.format("%b %d, %Y, %H:%M"))
}

// ---- Screens ----

fn title(note: &Value) -> String {
    let title = kit::line(ui::text(note, "title"));
    if title.is_empty() { "Untitled".into() } else { title }
}

fn note_actions(view: &mut View, note: &Value, look: bool) -> Vec<String> {
    let (id, title) = (ui::text(note, "_id"), title(note));
    let mut actions = vec![];
    if look {
        actions.push(view.act("Quick Look", "push", json!({"screen": "look", "id": id})));
    }
    actions.extend([
        view.act("Open in Inkdrop", "launch", link(id)),
        view.act("Copy Note Content", "copy-body", id),
        view.act("Copy Note Title", "copy", title.clone()),
        view.act("Paste Note Content", "paste-body", id),
        view.act("Copy Markdown Link", "copy", format!("[{title}]({})", link(id))),
        view.act("Copy Inkdrop Link", "copy", link(id)),
        view.danger("Delete Note", "delete", json!({"id": id, "title": title})),
    ]);
    actions
}

fn note_facts(note: &Value, books: &Value, tags: &Value) -> Vec<Value> {
    let now = kit::now();
    let mut facts = kit::labels(kit::ASIDE, &[("Created", when(&note["createdAt"], now)), ("Updated", when(&note["updatedAt"], now))]);
    facts.push(ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]));
    let named = |rows: &Value, id: &Value| kit::list(rows).iter().find(|row| row["_id"] == *id).cloned();
    let book = named(books, &note["bookId"]).map(|book| kit::line(ui::text(&book, "name"))).unwrap_or_default();
    facts.extend(kit::labels(kit::ASIDE, &[("Notebook", book)]));
    let shown: Vec<Value> = kit::list(&note["tags"]).iter().take(50).filter_map(|id| named(tags, id)).collect();
    if !shown.is_empty() {
        let tag = |tag: &Value| ui::node("List.Item.Detail.Metadata.TagList.Item", json!({"text": kit::line(ui::text(tag, "name")), "color": colour(ui::text(tag, "color"))}), vec![]);
        facts.push(ui::node("List.Item.Detail.Metadata.TagList", json!({"title": "Tags"}), shown.iter().map(tag).collect()));
    }
    facts
}

fn failure(state: &mut Value, mut view: View, reason: &str) -> Value {
    let actions = [view.act("Try Again", "again", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    kit::notice(state, view, "The Notes Could Not Be Loaded", reason, &actions)
}

async fn search_view(state: &mut Value, server: &Server) -> Value {
    let (query, screen) = (kit::query(state), kit::top(state));
    let sort = SORTS.iter().map(|(value, _)| *value).find(|value| *value == ui::text(&screen, "sort")).unwrap_or(SORTS[0].0);
    let (field, order) = sort.split_once('-').unwrap_or((sort, "asc"));
    let mut path = format!("/notes?keyword={}&sort={field}&limit=30", kit::encode(&query));
    if order == "desc" {
        path.push_str("&descending=true");
    }
    let (notes, books, tags) = tokio::join!(server.get(&path), server.get("/books"), server.get("/tags"));
    let mut view = View::default();
    let menu = kit::menu(&mut view, "Sort Notes", sort, "sort", &SORTS);
    let notes: Vec<Value> = match &notes {
        Ok(Value::Array(notes)) => notes.iter().filter(|note| known(ui::text(note, "_id")).is_ok()).take(30).cloned().collect(),
        Ok(_) => return failure(state, view, "Inkdrop returned something else than notes"),
        Err(reason) => return failure(state, view, reason),
    };
    // Without the names of notebooks and tags the notes are still useful.
    let (books, tags) = (books.unwrap_or_default(), tags.unwrap_or_default());
    let mut previews: Vec<String> = notes.iter().map(|note| cut(ui::text(note, "body"), PREVIEW)).collect();
    illustrate(server, &mut previews).await;
    let mut rows = vec![];
    for (note, preview) in notes.iter().zip(&previews) {
        let long = ui::text(note, "body").chars().nth(PREVIEW).is_some();
        let date: String = kit::local_time(note["updatedAt"].as_i64().unwrap_or(i64::MAX)).chars().take(10).collect();
        let actions = note_actions(&mut view, note, true);
        let mut row = kit::row(ui::text(note, "_id"), &title(note), "", "Document", &[if long { "shortened" } else { "" }, &date], &actions);
        kit::aside(&mut row, preview, note_facts(note, &books, &tags));
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No notes found", "", &[]));
    }
    let props = json!({"searchBarPlaceholder": "Search notes", "isShowingDetail": true});
    let mut root = ui::node("List", props, rows);
    root["props"]["searchBarAccessory"] = menu;
    kit::finish(state, view, "Search Notes", root)
}

async fn look_view(state: &mut Value, server: &Server) -> CoreResult {
    let note = server.note(ui::text(&kit::top(state), "id")).await?;
    let body = ui::text(&note, "body");
    let mut texts = [cut(body, QUICK_LOOK)];
    illustrate(server, &mut texts).await;
    let [mut markdown] = texts;
    if body.chars().nth(QUICK_LOOK).is_some() {
        markdown.push_str("\n\n*The note is longer. Open it in Inkdrop to read the rest.*");
    }
    let mut view = View::default();
    let actions = note_actions(&mut view, &note, false);
    Ok(kit::finish(state, view, &title(&note), kit::detail(&markdown, vec![], &actions)))
}

async fn form_view(state: &mut Value, server: &Server) -> CoreResult {
    let (books, tags) = tokio::join!(server.get("/books"), server.get("/tags"));
    let mut view = View::default();
    let (books, tags) = match books.and_then(|books| tags.map(|tags| (books, tags))) {
        Ok(both) => both,
        Err(reason) => return Ok(kit::needs_settings(state, "Inkdrop Could Not Be Reached", &reason)),
    };
    let names = |rows: &Value| -> Vec<(String, String)> {
        let mut names: Vec<_> = kit::list(rows).iter().map(|row| (ui::text(row, "_id").to_owned(), kit::line(ui::text(row, "name")))).collect();
        names.retain(|(id, name)| !id.is_empty() && !name.is_empty());
        names
    };
    let mut books = names(&books);
    books.sort_by_key(|(_, name)| name.to_lowercase());
    let mut options = vec![("", "Select a notebook")];
    options.extend(books.iter().map(|(id, name)| (id.as_str(), name.as_str())));
    let number = kit::form_number(state);
    if !kit::top(state)["note"].is_string() {
        kit::change_top(state, &json!({"note": fresh_id()?}));
    }
    let create = view.send("Create Note", "create", number);
    let fields = vec![
        kit::field("TextField", &kit::slot(state, "title"), "Title", "", "Note title"),
        kit::field("TextArea", &kit::slot(state, "body"), "Body", "", "Markdown works here"),
        kit::choice(&kit::slot(state, "book"), "Notebook", "", &options),
        kit::tags(&kit::slot(state, "tags"), "Tags", &[], &names(&tags)),
        kit::choice(&kit::slot(state, "status"), "Status", "none", &STATUSES),
    ];
    Ok(kit::finish(state, view, "Create Note", kit::form(&[create], fields)))
}

fn saved_view(state: &mut Value) -> Value {
    let screen = kit::top(state);
    let mut view = View::default();
    let actions = [view.act("Open in Inkdrop", "launch", link(ui::text(&screen, "id"))), view.act("Create Another Note", "back", Value::Null)];
    kit::message(state, view, "Saved New Note", ui::text(&screen, "title"), &actions)
}

async fn show(state: &mut Value, payload: &Value) -> CoreResult {
    let server = match Server::read(payload) {
        Ok(server) => server,
        Err(reason) => return Ok(kit::needs_settings(state, "Connect to Inkdrop", &reason)),
    };
    match ui::text(&kit::top(state), "screen") {
        "look" => look_view(state, &server).await,
        "create" => form_view(state, &server).await,
        "saved" => Ok(saved_view(state)),
        _ => Ok(search_view(state, &server).await),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "create-note" { json!({"screen": "create"}) } else { json!({"screen": "search", "q": ""}) };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(state, payload).await,
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "sort" => {
            if let Some(sort) = kit::chosen(payload) {
                kit::change_top(state, &json!({"sort": sort}));
            }
            show(state, payload).await
        }
        "launch" => kit::launch(ctx, data.as_str().unwrap_or_default(), "Tezbar could not open Inkdrop").await,
        "copy-body" | "paste-body" => {
            let note = Server::read(payload)?.note(data.as_str().unwrap_or_default()).await?;
            let body = ui::text(&note, "body");
            if verb == "paste-body" { kit::paste(ctx, body).await } else { ui::copy_text(ctx, body, "Copied").await }
        }
        "delete" => {
            let server = Server::read(payload)?;
            let id = known(ui::text(&data, "id"))?;
            if !kit::confirm(ctx, "Delete this note?", ui::text(&data, "title"), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            server.send(Request::new(reqwest::Method::DELETE, format!("{}/{id}", server.base))).await?;
            if kit::top(state)["screen"] == "look" {
                kit::pop(state);
            }
            Ok(kit::say(show(state, payload).await?, "Note deleted"))
        }
        "create" => {
            let (title, book) = (entered_line(payload, &kit::slot(state, "title")), entered(payload, &kit::slot(state, "book")));
            if title.is_empty() || book.is_empty() {
                return Err(if title.is_empty() { "Enter a title" } else { "Select a notebook" }.into());
            }
            let status = entered(payload, &kit::slot(state, "status"));
            let id = ui::text(&kit::top(state), "note").to_owned();
            let note = json!({
                "_id": id, "doctype": "markdown", "share": "private", "title": title,
                "body": ui::bounded(ui::text(&payload["formValues"], &kit::slot(state, "body")), 1_000_000),
                "bookId": book, "status": if status.is_empty() { "none".into() } else { status },
                "tags": kit::picked(payload, &kit::slot(state, "tags")),
            });
            Server::read(payload)?.save(&note).await?;
            kit::change_top(state, &json!({"form": null, "note": null}));
            kit::push(state, json!({"screen": "saved", "id": id, "title": title}));
            Ok(saved_view(state))
        }
        _ => show(state, payload).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_notes_end_with_a_whole_line() {
        assert_eq!(cut("short", 10), "short");
        assert_eq!(cut("один\nдва три", 7), "один");
        assert_eq!(cut("без строк 👋👋", 11), "без строк 👋");
        assert_eq!(cut("```js\nlet a;\nlet b;\n```", 15), "```js\nlet a;\n```");
    }

    #[test]
    fn pictures_are_found_and_checked() {
        assert_eq!(pictures("![a](inkdrop://file:Ab-1) inkdrop://file:Ab-1 ![b](inkdrop://file:x/../y) inkdrop://file:"), ["file:Ab-1"]);
        let file = |kind: &str, data: &str| json!({"_attachments": {"index": {"content_type": kind, "data": data}}});
        assert_eq!(picture(&file("image/png", "QUJD")).as_deref(), Some("data:image/png;base64,QUJD"));
        assert!(picture(&file("text/html", "QUJD")).is_none() && picture(&file("image/png", "\")")).is_none() && picture(&Value::Null).is_none());
    }

    #[test]
    fn ids_stay_inside_their_address() {
        assert!(known("note:a_B-9").is_ok());
        for bad in ["", "note:", "note:../books", "book:a", "note:a?b"] {
            assert!(known(bad).is_err(), "{bad}");
        }
        let id = fresh_id().unwrap();
        assert!(known(&id).is_ok() && id.len() == 14 && id != fresh_id().unwrap());
        assert_eq!(link(&id), format!("inkdrop://note/{}", &id[5..]));
    }

    #[test]
    fn dates_are_told_in_days() {
        assert_eq!((days_ago(0), days_ago(1), days_ago(-1), days_ago(40), days_ago(-3)), ("today".into(), "yesterday".into(), "tomorrow".into(), "40 days ago".into(), "in 3 days".into()));
        assert!(when(&json!(1_700_000_000_000_i64), 1_700_000_000_000 + 86_400_000).starts_with("yesterday / Nov 1"));
        assert_eq!((when(&Value::Null, 0), when(&json!(i64::MAX), 0)), (String::new(), String::new()));
    }
}
