//! Sessions of Devin: browse and search them, read the latest messages, write to one, start one.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const SERVICE: &str = "Devin";
const STORE: &str = "sessions";
const PAGE: usize = 50;
const RECENT: usize = 20;
/// What the interface accepts.
const PROMPT: usize = 30_000;
const TAGS: usize = 50;

struct Devin {
    create: bool,
    key: Result<String, Fault>,
    api: Result<String, Fault>,
    app: Result<String, Fault>,
    email: String,
}

/// A time of the interface; without a zone it is UTC.
fn time(raw: &str) -> Option<DateTime<Utc>> {
    let zoned = DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Utc));
    zoned.ok().or_else(|| NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|at| at.and_utc()))
}

fn full(raw: &str) -> String {
    time(raw).map(|at| at.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string()).unwrap_or_default()
}

fn ago(raw: &str, now: DateTime<Utc>) -> String {
    let Some(at) = time(raw) else { return String::new() };
    let minutes = (now - at).num_minutes();
    match minutes {
        ..1 => "just now".into(),
        1..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        1440..43_200 => format!("{}d ago", minutes / 1440),
        43_200..518_400 => format!("{}mo ago", minutes / 43_200),
        _ => format!("{}y ago", minutes / 518_400),
    }
}

/// Where a session is in the web app. The service may send a full address, a path or nothing.
fn address(id: &str, app: &str, given: &str) -> String {
    if given.is_empty() {
        return format!("{app}/sessions/{}", sdk::encode_component(id.strip_prefix("devin-").unwrap_or(id)));
    }
    let lower = given.to_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return given.to_owned();
    }
    format!("{app}/{}", given.trim_start_matches('/'))
}

fn session(raw: &Value, app: &str) -> Option<Value> {
    let id = ui::clean_line(text(raw, "session_id"), 300);
    if id.is_empty() {
        return None;
    }
    let first = |names: [&str; 2]| names.into_iter().map(|name| text(raw, name)).find(|value| !value.is_empty()).unwrap_or_default();
    let (title, status) = (ui::clean_line(text(raw, "title"), 300), first(["status_enum", "status"]));
    let output = &raw["structured_output"];
    let blank = match output {
        Value::Null => true,
        Value::String(value) => value.trim().is_empty(),
        Value::Array(value) => value.is_empty(),
        Value::Object(value) => value.is_empty(),
        _ => false,
    };
    let output = if blank { String::new() } else { serde_json::to_string_pretty(output).unwrap_or_default() };
    Some(json!({
        "id": id, "title": if title.is_empty() { &id } else { &title },
        "status": if status.is_empty() { "unknown".into() } else { ui::clean_line(status, 100) },
        "created": text(raw, "created_at"), "updated": text(raw, "updated_at"),
        "playbook": ui::clean_line(text(raw, "playbook_id"), 300), "snapshot": ui::clean_line(text(raw, "snapshot_id"), 300),
        "email": ui::clean_line(text(raw, "requesting_user_email"), 300),
        "pull": web::safe_link(text(&raw["pull_request"], "url")).unwrap_or_default(),
        "output": ui::bounded(&output, 60_000), "tags": kit::strings(&raw["tags"]).iter().map(|tag| ui::clean_line(tag, 200)).collect::<Vec<_>>(),
        "url": address(&id, app, first(["url", "session_url"])),
    }))
}

/// "suspend_requested" as "Suspend Requested".
fn label(status: &str) -> String {
    let word = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>())
    };
    status.split('_').filter_map(word).collect::<Vec<_>>().join(" ")
}

fn active(status: &str) -> bool {
    status == "working" || status == "resumed" || status.starts_with("resume_requested") || status.starts_with("suspend_requested")
}

fn icon(status: &str) -> Value {
    let (source, tint) = match status {
        "finished" => ("raycast-checkmark", "green"),
        "blocked" => ("raycast-exclamation-mark", "orange"),
        "expired" => ("raycast-xmark", "red"),
        _ if status.starts_with("suspend_requested") => ("raycast-minus", "yellow"),
        _ if active(status) => ("raycast-dot", "blue"),
        _ => ("raycast-circle", "secondaryText"),
    };
    kit::icon(source, tint)
}

fn subtitle(one: &Value) -> String {
    let (email, id) = (text(one, "email"), text(one, "id"));
    if !email.is_empty() {
        return email.into();
    }
    if let Some(tag) = one["tags"][0].as_str() {
        return tag.into();
    }
    let letters: Vec<char> = id.chars().collect();
    if letters.len() <= 18 {
        return id.into();
    }
    let part = |some: &[char]| some.iter().collect::<String>();
    format!("{}...{}", part(&letters[..8]), part(&letters[letters.len() - 6..]))
}

/// Who wrote a message, when, and the text. Messages come in several shapes.
fn message(raw: &Value) -> Option<Value> {
    let named = |names: &[&str]| names.iter().filter_map(|name| raw[*name].as_str()).next();
    let body = match named(&["message", "text", "body", "content"]) {
        Some(body) => body.to_owned(),
        None => {
            let parts = kit::array(&raw["content"]).iter().map(|part| part.as_str().unwrap_or(text(part, "text"))).filter(|part| !part.is_empty());
            parts.collect::<Vec<_>>().join("\n")
        }
    };
    if body.trim().is_empty() {
        return None;
    }
    let kind = text(raw, "type");
    let author = match named(&["role", "author", "sender", "username"]).map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) if name.contains('@') => "You",
        Some(name) => name,
        None if kind == "devin_message" => "Devin",
        None if kind.contains("user_message") => "You",
        None => "Message",
    };
    Some(json!({"author": ui::clean_line(author, 200), "body": ui::bounded(body.trim(), 30_000), "at": named(&["created_at", "timestamp"])}))
}

fn markdown(one: &Value, messages: Option<&[Value]>, output: usize) -> String {
    let safe = |name: &str| ui::escape_markdown(text(one, name));
    let tags: Vec<String> = kit::strings(&one["tags"]).iter().map(|tag| format!("`{}`", tag.replace('`', "'"))).collect();
    let mut lines = vec![
        format!("# {}", safe("title")),
        format!("**Status**  \n{}", ui::escape_markdown(&label(text(one, "status")))),
        format!("**Updated**  \n{}", full(text(one, "updated"))),
        format!("**Created**  \n{}", full(text(one, "created"))),
        format!("**Session ID**  \n`{}`", text(one, "id").replace('`', "'")),
        format!("**Tags**  \n{}", if tags.is_empty() { "_None_".into() } else { tags.join(" ") }),
    ];
    for (title, name) in [("Creator", "email"), ("Pull Request", "pull")] {
        if !text(one, name).is_empty() {
            lines.push(format!("**{title}**  \n{}", safe(name)));
        }
    }
    if !text(one, "output").is_empty() {
        lines.push(format!("## Structured Output\n\n{}", kit::fenced("json", &ui::bounded(text(one, "output"), output))));
    }
    lines.push("## Recent Messages".into());
    lines.push(match messages {
        None => "_Show Details loads them._".into(),
        Some([]) => "_No messages returned by the API._".into(),
        Some(all) => {
            let one = |message: &Value| {
                let at = full(text(message, "at"));
                let at = if at.is_empty() { at } else { format!(" · {at}") };
                format!("**{}**{at}\n\n{}", ui::escape_markdown(text(message, "author")), text(message, "body"))
            };
            all.iter().map(one).collect::<Vec<_>>().join("\n\n---\n\n")
        }
    });
    lines.join("\n\n")
}

/// Favorites in their order, then the last used ones, then the newest.
fn sorted<'a>(all: &'a [Value], favorites: &[String], recents: &[String]) -> Vec<&'a Value> {
    let mut rows: Vec<&Value> = all.iter().collect();
    rows.sort_by_cached_key(|one| {
        let place = |list: &[String]| list.iter().position(|id| *id == *text(one, "id")).unwrap_or(usize::MAX);
        let newest = std::cmp::Reverse(time(text(one, "updated")));
        let favorite = place(favorites);
        (favorite, if favorite == usize::MAX { place(recents) } else { 0 }, newest)
    });
    rows
}

impl Devin {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let (url, key) = (format!("{}{path}", self.api.clone()?), self.key.clone()?);
        let request = || Request::get(&url).bearer(&key).allow_http().limit(16 * 1024 * 1024);
        kit::judge(kit::read(request).await?, SERVICE)
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let request = Request::post(format!("{}{path}", self.api.clone()?), body).bearer(&self.key.clone()?).allow_http().timeout(60);
        kit::judge(kit::write(request).await?, SERVICE)
    }

    fn headings(&self, one: &Value) -> (usize, String) {
        let (owner, name) = match self.email.as_str() {
            "" => (0, "All Sessions"),
            own if text(one, "email").to_lowercase() == own => (0, "My Sessions"),
            _ => (1, "Everyone Else"),
        };
        let (kind, state) = match text(one, "status") {
            status if active(status) => (0, "Active"),
            "finished" => (1, "Finished"),
            _ => (2, "Other"),
        };
        (owner * 3 + kind, format!("{name} · {state}"))
    }

    fn common(&self, view: &mut View, one: &Value, details: bool) -> Vec<String> {
        let (id, url) = (text(one, "id"), text(one, "url"));
        let mut actions = vec![view.action("Open in Devin", "visit", json!({"id": id, "url": url}))];
        if details {
            actions.push(view.action("Show Details", "push", json!({"kind": "session", "session": one})));
        }
        actions.push(view.action("Send Message", "push", json!({"kind": "message", "id": id, "title": one["title"]})));
        actions
    }

    fn copies(&self, view: &mut View, one: &Value, actions: &mut Vec<String>) {
        actions.push(kit::copy(view, "Copy Session ID", text(one, "id"), "Copied to Clipboard"));
        actions.push(kit::copy(view, "Copy Session URL", text(one, "url"), "Copied to Clipboard"));
        kit::link(view, actions, "Open Pull Request", text(one, "pull"));
    }

    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let (favorites, recents) = (kit::strings(&screen["favorites"]), kit::strings(&screen["recents"]));
        let mut all = sorted(kit::array(&screen["rows"]), &favorites, &recents);
        all.sort_by_key(|one| self.headings(one).0);
        let words = |one: &&Value| {
            let tags = kit::strings(&one["tags"]).join("\n");
            ["id", "title", "email", "playbook", "snapshot"].iter().map(|name| text(one, name)).chain([label(text(one, "status")).as_str(), &tags]).collect::<Vec<_>>().join("\n")
        };
        let (rows, hidden) = kit::window(screen, all.into_iter(), words);
        let create = json!({"kind": "create", "pushed": true});
        let now = Utc::now();
        let mut children = vec![];
        for one in rows {
            let id = text(one, "id");
            let favorite = favorites.iter().any(|known| known == id);
            let mut actions = self.common(view, one, true);
            actions.push(view.action("Create Session", "push", create.clone()));
            actions.push(view.action(if favorite { "Remove Favorite" } else { "Add Favorite" }, "favorite", id));
            self.copies(view, one, &mut actions);
            actions.push(view.action("Refresh Sessions", "refresh", Value::Null));
            let mut accessories = vec![kit::note(ago(text(one, "updated"), now))];
            if favorite {
                accessories.insert(0, kit::note("★"));
            }
            let mut row = Row { id, title: text(one, "title"), subtitle: &subtitle(one), icon: icon(text(one, "status")), accessories, actions }.build();
            kit::aside(&mut row, &markdown(one, None, 4000), vec![]);
            children.push((self.headings(one).1, row));
        }
        let mut children = kit::sections(children);
        if children.is_empty() {
            let ids = [view.action("Create Session", "push", create), view.action("Refresh Sessions", "refresh", Value::Null)];
            let hint = if text(screen, "query").is_empty() { "Create a session to get started." } else { "Try a different search term or refresh the list." };
            children.push(ui::empty("List.EmptyView", "No matching sessions", hint, &ids));
        }
        if screen["more"] == true {
            let actions = vec![view.action("Load More Sessions", "more", Value::Null)];
            children.push(Row { id: "load-more", title: "Load More Sessions", icon: kit::icon("raycast-arrowdown", "secondaryText"), actions, ..Row::default() }.build());
        }
        let mut list = kit::searchable(screen, "Search Devin sessions by title, ID, tag, or creator", hidden, children);
        list["props"]["isShowingDetail"] = json!(true);
        Page::new("Devin", list)
    }

    /// Puts a session in front of the last used ones. Losing that order is no reason to stop.
    async fn touch(&self, ctx: &ExtensionContext, id: &str, screen: &mut Value) {
        let id = id.to_owned();
        let saved = sdk::update_store(ctx, STORE, move |store| {
            let mut recents = kit::strings(&store["recents"]);
            recents.retain(|known| *known != id);
            recents.insert(0, id);
            recents.truncate(RECENT);
            store["recents"] = json!(recents);
            Ok(())
        });
        let _ = saved.await;
        self.places(ctx, screen).await;
    }

    async fn places(&self, ctx: &ExtensionContext, screen: &mut Value) {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        screen["favorites"] = json!(kit::strings(&store["favorites"]));
        screen["recents"] = json!(kit::strings(&store["recents"]));
    }

    async fn start(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = |name| kit::given(payload, name);
        let tags: Vec<&str> = given("tags").split(',').map(str::trim).filter(|tag| !tag.is_empty()).collect();
        let mut errors = vec![];
        if given("prompt").is_empty() {
            errors.push(("prompt", "Please enter a prompt before creating a session.".to_owned()));
        } else if given("prompt").chars().count() > PROMPT {
            errors.push(("prompt", format!("A prompt can have at most {PROMPT} characters.")));
        }
        if tags.len() > TAGS {
            errors.push(("tags", format!("At most {TAGS} tags are possible.")));
        }
        let limit = given("maxAcuLimit").parse::<u32>().ok().filter(|limit| *limit > 0);
        if limit.is_none() && !given("maxAcuLimit").is_empty() {
            errors.push(("maxAcuLimit", "Enter a positive whole number or leave this empty.".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let app = self.app.clone()?;
        let mut body = json!({"prompt": given("prompt"), "unlisted": kit::ticked(payload, "unlisted"), "idempotent": kit::ticked(payload, "idempotent")});
        for (name, field) in [("title", "title"), ("snapshot_id", "snapshotId"), ("playbook_id", "playbookId")] {
            if !given(field).is_empty() {
                body[name] = json!(given(field));
            }
        }
        if !tags.is_empty() {
            body["tags"] = json!(tags);
        }
        let cost = match limit {
            Some(limit) => {
                body["max_acu_limit"] = json!(limit);
                format!("It may use up to {limit} ACUs of your plan.")
            }
            None => "It uses ACUs of your plan, and no limit is set.".into(),
        };
        if !kit::confirm(ctx, "Create This Devin Session?", &format!("Devin starts to work on your prompt at once. {cost}"), "Create Session").await? {
            return Ok(After::Stay);
        }
        let answer = self.post("/sessions", body).await?;
        let id = ui::clean_line(text(&answer, "session_id"), 300);
        if id.is_empty() {
            return Err(Fault::titled("Unclear Answer", "Devin accepted the request but named no session. Look at the list of sessions before trying again."));
        }
        let url = address(&id, &app, text(&answer, "url"));
        // The session exists. A browser that does not open must not look like a failed attempt.
        let _ = ui::open_url(ctx, &url).await;
        let title = if answer["is_new_session"] == false { "Reused existing session" } else { "Session created" };
        if screen["pushed"] == true {
            return kit::done(title, id);
        }
        *screen = json!({"kind": "created", "id": id, "url": url, "title": title});
        kit::said(title, id)
    }

    async fn send(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let message = kit::given(payload, "message");
        if message.is_empty() {
            return Err(kit::invalid(screen, payload, &[("message", "Please enter a message before sending.".into())]));
        }
        kit::typed(screen, payload);
        let question = format!("Devin reads it in “{}” and may go on working, which uses ACUs of your plan.", text(screen, "title"));
        if !kit::confirm(ctx, "Send This Message?", &question, "Send Message").await? {
            return Ok(After::Stay);
        }
        let id = text(screen, "id").to_owned();
        let answer = self.post(&format!("/sessions/{}/message", sdk::encode_component(&id)), json!({"message": message})).await?;
        self.touch(ctx, &id, screen).await;
        kit::done("Message sent", ui::clean_line(text(&answer, "detail"), 300))
    }
}

impl App for Devin {
    fn home(&self, _: &Value) -> Value {
        if self.create { json!({"kind": "create"}) } else { kit::listing("sessions", json!({})) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "sessions" => {
                let app = self.app.clone()?;
                let appending = std::mem::take(&mut screen["appending"]) == true;
                let offset = if appending { screen["offset"].as_u64().unwrap_or(0) } else { 0 };
                let answer = self.get(&format!("/sessions?limit={PAGE}&offset={offset}")).await?;
                let found = answer["sessions"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
                let mut rows = if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] };
                for one in found.iter().filter_map(|raw| session(raw, &app)) {
                    if rows.iter().all(|known| known["id"] != one["id"]) {
                        rows.push(one);
                    }
                }
                screen["rows"] = json!(rows);
                screen["offset"] = json!(offset + found.len() as u64);
                screen["more"] = json!(found.len() >= PAGE);
                self.places(ctx, screen).await;
            }
            "session" => {
                let app = self.app.clone()?;
                let answer = self.get(&format!("/sessions/{}", sdk::encode_component(text(&screen["session"], "id")))).await?;
                let all: Vec<Value> = kit::array(&answer["messages"]).iter().filter_map(message).collect();
                screen["messages"] = json!(&all[all.len().saturating_sub(5)..]);
                if let Some(now) = session(&answer, &app) {
                    screen["session"] = now;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let field = |kind: &str, id: &str, title: &str, extra: Value| kit::field(kind, id, title, screen, if kind == "Checkbox" { json!(false) } else { json!("") }, extra);
        match text(screen, "kind") {
            "sessions" => self.list(screen, view),
            "session" => {
                let one = &screen["session"];
                let mut actions = self.common(view, one, false);
                self.copies(view, one, &mut actions);
                actions.push(kit::refresh(view));
                Page::new(text(one, "title"), kit::detail(&markdown(one, Some(kit::array(&screen["messages"])), 60_000), vec![], actions))
            }
            "message" => {
                let submit = view.submit("Send Message", "send", Value::Null);
                let message = field("TextArea", "message", "Message", json!({"placeholder": "Send additional instructions to this Devin session"}));
                Page::new(format!("Message {}", text(screen, "id")), kit::form(vec![message], vec![submit]))
            }
            "created" => kit::finished_page(text(screen, "title"), text(screen, "id"), "Create Another Session", view, |view| {
                let mut actions = vec![];
                kit::link(view, &mut actions, "Open in Devin", text(screen, "url"));
                actions.push(kit::copy(view, "Copy Session URL", text(screen, "url"), "Copied to Clipboard"));
                actions
            }),
            _ => {
                let submit = view.submit("Create Session", "create", Value::Null);
                let hint = |hint: &str| json!({"placeholder": hint});
                let fields = vec![
                    field("TextArea", "prompt", "Prompt", hint("Describe the task for Devin")),
                    field("TextField", "title", "Title", hint("Optional custom title")),
                    field("TextField", "tags", "Tags", hint("frontend, bugfix, urgent")),
                    field("TextField", "snapshotId", "Snapshot ID", hint("Optional snapshot ID")),
                    field("TextField", "playbookId", "Playbook ID", hint("Optional playbook ID")),
                    field("TextField", "maxAcuLimit", "Max ACU Limit", hint("Optional positive integer")),
                    field("Checkbox", "unlisted", "Visibility", json!({"label": "Create as unlisted session"})),
                    field("Checkbox", "idempotent", "", json!({"label": "Reuse an existing matching session when supported"})),
                ];
                Page::new("Create Devin Session", kit::form(fields, vec![submit]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => self.start(ctx, payload, screen).await,
            "send" => self.send(ctx, payload, screen).await,
            "restart" => {
                *screen = self.home(payload);
                Ok(After::Redraw)
            }
            "more" => {
                screen["appending"] = json!(true);
                Ok(After::Reload)
            }
            "visit" => {
                ui::open_url(ctx, text(&data, "url")).await?;
                self.touch(ctx, text(&data, "id"), screen).await;
                Ok(After::Redraw)
            }
            "favorite" => {
                let id = data.as_str().unwrap_or_default().to_owned();
                let saved = sdk::update_store(ctx, STORE, move |store| {
                    let mut all = kit::strings(&store["favorites"]);
                    let before = all.len();
                    all.retain(|known| *known != id);
                    if all.len() == before {
                        all.insert(0, id);
                    }
                    store["favorites"] = json!(all);
                    Ok(())
                });
                saved.await.map_err(|error| Fault::titled("Favorite Not Saved", error))?;
                self.places(ctx, screen).await;
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let address = |name: &str, default: &str, label: &str| {
        let typed = text(preferences, name).trim();
        kit::server(if typed.is_empty() { default } else { typed }, label)
    };
    let app = Devin {
        create: command == "create-session",
        key: kit::secret(preferences, "apiKey", "Devin API Key"),
        api: address("apiBaseUrl", "https://api.devin.ai/v1", "Devin API URL"),
        app: address("appBaseUrl", "https://app.devin.ai", "Devin App URL"),
        email: text(preferences, "currentUserEmail").trim().to_lowercase(),
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_read_with_care() {
        let raw = json!({"session_id": "devin-ab/c", "title": " ", "status": "running", "status_enum": "suspend_requested_frontend", "structured_output": {}, "tags": ["a", 4], "pull_request": {"url": "javascript:1"}});
        let one = session(&raw, "https://app.example").unwrap();
        assert_eq!((text(&one, "title"), text(&one, "url"), text(&one, "output"), text(&one, "pull")), ("devin-ab/c", "https://app.example/sessions/ab%2Fc", "", ""));
        assert_eq!((label(text(&one, "status")), subtitle(&one)), ("Suspend Requested Frontend".into(), "a".into()));
        assert!(session(&json!("x"), "a").is_none() && session(&json!({"session_id": ""}), "a").is_none());
        assert_eq!(address("x", "https://a.example", "/s/1"), "https://a.example/s/1");
        assert_eq!(address("x", "https://a.example", "HTTPS://b.example/1"), "HTTPS://b.example/1");
        assert_eq!(subtitle(&json!({"id": "devin-0123456789Жabcdef"})), "devin-01...abcdef");
    }

    #[test]
    fn messages_come_in_many_shapes() {
        let author = |raw: Value| message(&raw).map(|one| text(&one, "author").to_owned());
        assert_eq!(author(json!({"type": "devin_message", "message": "x"})).as_deref(), Some("Devin"));
        assert_eq!(author(json!({"type": "initial_user_message", "message": "x"})).as_deref(), Some("You"));
        assert_eq!(author(json!({"username": "a@b.example", "text": "x"})).as_deref(), Some("You"));
        assert_eq!(author(json!({"content": ["x", {"text": "y"}, 4]})).as_deref(), Some("Message"));
        assert_eq!(message(&json!({"content": ["x", {"text": "y"}, 4]})).unwrap()["body"], "x\ny");
        assert!(message(&json!({"message": " "})).is_none() && message(&json!(null)).is_none());
    }

    #[test]
    fn favorites_and_recent_ones_come_first() {
        let row = |id: &str, at: &str| json!({"id": id, "updated": at});
        let all = [row("old", "2026-01-01T00:00:00Z"), row("new", "2026-02-01T00:00:00.5"), row("used", ""), row("fav", "")];
        let ids: Vec<&str> = sorted(&all, &["fav".into()], &["fav".into(), "used".into()]).into_iter().map(|one| text(one, "id")).collect();
        assert_eq!(ids, ["fav", "used", "new", "old"]);
    }

    #[test]
    fn times_are_relative() {
        let now = time("2026-06-10T12:00:00Z").unwrap();
        for (at, expected) in [("2026-06-10T12:30:00Z", "just now"), ("2026-06-10T11:58:00", "2m ago"), ("2026-06-10T14:00:00+05:00", "3h ago"), ("2026-06-01T12:00:00Z", "9d ago"), ("2026-03-01T12:00:00Z", "3mo ago"), ("2024-01-01T00:00:00Z", "2y ago"), ("нет", "")] {
            assert_eq!(ago(at, now), expected, "{at}");
        }
    }
}
