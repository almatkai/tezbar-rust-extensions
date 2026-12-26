//! Searches and saves memories in Nowledge Mem, a program on this computer or a server of the user.
use crate::kit::{self, icon, refresh, show, text, After, App, Fact, Fault, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use url::Url;

const DEFAULT: &str = "http://127.0.0.1:14242";
const SERVICE: &str = "Nowledge Mem";
const IMPORTANCE: [(&str, &str, f64); 4] = [("0.9", "Critical (0.9)", 0.9), ("0.7", "Important (0.7)", 0.7), ("0.5", "Normal (0.5)", 0.5), ("0.3", "Minor (0.3)", 0.3)];

struct Memories;

/// Where the memories are.
#[derive(Debug, PartialEq)]
struct Server {
    base: Url,
    key: Option<String>,
    space: Option<String>,
}

fn server_address(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim().trim_end_matches('/')).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && plain).then_some(url)
}

impl Server {
    /// The settings, completed by the file that Mem's own command line program keeps.
    fn from(payload: &Value, file: &Value) -> Result<Self, Fault> {
        let saved = Some(text(file, "apiUrl")).filter(|raw| !raw.trim().is_empty());
        let raw = kit::setting(payload, "serverUrl").or(saved).unwrap_or(DEFAULT);
        let base = server_address(raw).ok_or_else(|| Fault::setup("Server Address Not Usable", "Enter an address such as http://127.0.0.1:14242 in the settings of this extension."))?;
        let mut key = kit::key(payload, "apiKey").map(str::to_owned);
        if key.is_none() {
            // The key in the file belongs to the server in the file and goes nowhere else.
            let owner = server_address(saved.unwrap_or(DEFAULT));
            let kept = text(file, "apiKey").trim();
            if owner.as_ref() == Some(&base) && !kept.is_empty() && kept.bytes().all(|b| b.is_ascii_graphic()) {
                key = Some(kept.to_owned());
            }
        }
        let space = kit::setting(payload, "space").unwrap_or(text(file, "space").trim());
        Ok(Self { base, key, space: (!space.is_empty()).then(|| ui::clean_line(space, 200)) })
    }

    async fn find(payload: &Value) -> Result<Self, Fault> {
        let path = kit::home().map(|home| home.join(".nowledge-mem").join("config.json"));
        let file = match path {
            // A missing or broken file is no obstacle: the settings are enough.
            Some(path) => tokio::fs::read(path).await.ok().filter(|bytes| bytes.len() < 1_000_000).and_then(|bytes| serde_json::from_slice(&bytes).ok()),
            None => None,
        };
        Self::from(payload, &file.unwrap_or(Value::Null))
    }

    fn is_local(&self) -> bool {
        matches!(self.base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    }

    fn shown(&self) -> String {
        self.base.as_str().trim_end_matches('/').to_owned()
    }

    async fn call(&self, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut url = Url::parse(&format!("{}{path}", self.shown())).map_err(|_| "Invalid address")?;
        let mut request = match body {
            Some(mut body) => {
                if let (Some(space), Some(fields)) = (&self.space, body.as_object_mut()) {
                    fields.insert("space_id".into(), json!(space));
                }
                Request::post(url, body)
            }
            None => {
                if let Some(space) = &self.space {
                    url.query_pairs_mut().append_pair("space_id", space);
                }
                Request::get(url)
            }
        };
        // Only the address the user set can be without encryption: usually this computer.
        request = request.allow_http().timeout(30);
        if let Some(key) = &self.key {
            request = request.bearer(key).header("X-NMEM-API-Key", key);
        }
        let reply = request.send().await.map_err(|error| Fault::setup("Nowledge Mem Not Reachable", format!("Start Nowledge Mem, or check the server address in the settings. {error}")))?;
        if reply.ok() {
            return reply.json().map_err(|_| kit::unreadable(SERVICE));
        }
        let mut fault = kit::refused(reply.status, SERVICE);
        let body = reply.json().unwrap_or_default();
        let mut said = [show(&body["detail"]), show(&body["message"])].into_iter().find(|said| !said.is_empty()).unwrap_or_default();
        if let Some(key) = &self.key {
            said = said.replace(key.as_str(), "…");
        }
        if !said.is_empty() {
            fault.message = format!("{} It says: {}", fault.message, ui::clean_line(&said, 300));
        }
        Err(fault)
    }
}

/// One form for the two shapes in which the server describes a memory.
fn memory(raw: &Value, score: Option<f64>) -> Value {
    let labels = if raw["labels"].is_array() { &raw["labels"] } else { &raw["label_ids"] };
    let labels: Vec<String> = kit::array(labels).iter().map(show).filter(|label| !label.is_empty()).take(50).collect();
    json!({
        "id": show(&raw["id"]), "title": show(&raw["title"]), "content": ui::bounded(text(raw, "content"), 100_000), "score": score,
        "type": show(&raw["unit_type"]), "created": raw["created_at"], "time": show(&raw["time"]), "labels": labels,
        "favorite": raw["is_favorite"] == true, "source": show(&raw["source"]),
        "confidence": raw["confidence"].as_f64().filter(|n| *n > 0.0), "rating": raw["rating"].as_f64().filter(|n| *n > 0.0),
    })
}

fn percent(share: f64) -> String {
    format!("{:.0}%", (share * 100.0).clamp(0.0, 100.0))
}

fn relevance(score: f64) -> &'static str {
    match score {
        s if s >= 0.9 => "Excellent",
        s if s >= 0.7 => "Strong",
        s if s >= 0.5 => "Good",
        s if s >= 0.3 => "Partial",
        _ => "Weak",
    }
}

fn tint(score: f64) -> &'static str {
    if score >= 0.8 { "green" } else if score >= 0.5 { "orange" } else { "secondaryText" }
}

fn symbol(kind: &str) -> &'static str {
    match kind {
        "insight" => "💡",
        "decision" => "🔨",
        "experience" => "📖",
        "fact" => "document",
        "procedure" => "📋",
        "preference" => "heart",
        _ => "🧠",
    }
}

fn age(created: &Value, now: i64) -> String {
    let Some(at) = kit::moment(created) else { return String::new() };
    match now.saturating_sub(at) / 86_400_000 {
        i64::MIN..=0 => "Today".into(),
        1 => "Yesterday".into(),
        days @ 2..30 => format!("{days}d ago"),
        _ => kit::local(at, "%b %-d"),
    }
}

/// The address that shows a memory in the Nowledge Mem app.
fn app_link(id: &str) -> Option<String> {
    let safe = !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    safe.then(|| format!("nowledgemem://memory/{id}"))
}

fn relevant(screen: &Value) -> Vec<&Value> {
    kit::array(&screen["rows"]).iter().filter(|row| row["score"].as_f64().is_some_and(|score| score >= 0.5)).collect()
}

/// Actions both the list and the page of a memory offer. `at` is the row, or null on the page.
fn actions(view: &mut View, memory: &Value, at: &Value) -> Vec<String> {
    let mut ids = vec![view.action("Copy Content", "copy-content", at.clone())];
    if !text(memory, "title").is_empty() {
        ids.push(kit::copy(view, "Copy Title", text(memory, "title"), "Copied the title"));
    }
    if let Some(link) = app_link(text(memory, "id")) {
        ids.push(view.action("Open in Nowledge Mem", "app", link));
    }
    ids
}

fn draw_memory(memory: &Value, view: &mut View) -> (String, Value) {
    let mut facts = vec![];
    if let Some(score) = memory["score"].as_f64() {
        facts.push(Fact::Label("Relevance", format!("{} — {}", percent(score), relevance(score))));
    }
    facts.push(Fact::Label("Type", show(&memory["type"])));
    facts.push(Fact::Label("Created", kit::moment(&memory["created"]).map(|at| kit::local(at, "%B %-d, %Y, %H:%M")).unwrap_or_default()));
    if let Some(confidence) = memory["confidence"].as_f64() {
        facts.push(Fact::Label("Confidence", percent(confidence)));
    }
    if let Some(rating) = memory["rating"].as_f64() {
        facts.push(Fact::Label("Importance", if rating >= 0.8 { "High" } else if rating >= 0.5 { "Normal" } else { "Low" }.into()));
    }
    facts.push(Fact::Label("Saved", show(&memory["time"])));
    facts.push(Fact::Label("Source", show(&memory["source"])));
    let labels: Vec<String> = kit::array(&memory["labels"]).iter().map(show).collect();
    if !labels.is_empty() {
        facts.extend([Fact::Line, Fact::Tags("Labels", labels)]);
    }
    let ids = actions(view, memory, &Value::Null);
    let title = text(memory, "title");
    (if title.is_empty() { "Untitled" } else { title }.into(), kit::detail(&kit::own_markdown(text(memory, "content")), facts, ids))
}

fn draw_working(screen: &Value, view: &mut View) -> (String, Value) {
    let title = "Working Memory".to_owned();
    if screen["exists"] != true {
        let ids = vec![refresh(view)];
        let markdown = "# No Working Memory Yet\n\nNowledge Mem writes this briefing every day once Background Intelligence is turned on there.";
        return (title, kit::detail(markdown, vec![], ids));
    }
    let content = text(screen, "content");
    let size = format!("{} words · {} lines", content.split_whitespace().count(), content.split('\n').count());
    let facts = vec![
        Fact::Label("Connection", show(&screen["server"])),
        Fact::Label("Space", show(&screen["space"])),
        Fact::Label("Date", show(&screen["date"])),
        Fact::Label("Size", size),
        Fact::Label("Source File", show(&screen["file"])),
    ];
    let ids = vec![
        view.action("Copy Working Memory", "copy-content", Value::Null),
        view.action("Open in Nowledge Mem", "app", "nowledgemem://working-memory"),
        refresh(view),
    ];
    (title, kit::detail(&kit::own_markdown(content), facts, ids))
}

fn draw_form(view: &mut View) -> (String, Value) {
    let ids = vec![view.submit("Save Memory", "save", Value::Null)];
    let options = IMPORTANCE.iter().map(|(value, title, _)| (*value, (*title).to_owned()));
    let fields = vec![
        kit::field("TextArea", "content", "Content", json!(""), json!({"placeholder": "What do you want to remember?", "required": true})),
        kit::field("TextField", "title", "Title", json!(""), json!({"placeholder": "A short title you will search for (optional)"})),
        kit::choice("Dropdown", "importance", "Importance", json!("0.5"), options),
    ];
    ("Add Memory".into(), kit::form(fields, ids))
}

async fn save(ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
    let values = &payload["formValues"];
    let (content, title) = (text(values, "content").trim(), text(values, "title").trim());
    if content.is_empty() {
        return Err(Fault::titled("Content Is Missing", "Write what you want to remember."));
    }
    let importance = IMPORTANCE.iter().find(|(value, ..)| *value == text(values, "importance")).map_or(0.5, |(.., number)| *number);
    let server = Server::find(payload).await?;
    let place = server.space.as_ref().map(|space| format!(" in the space \"{space}\"")).unwrap_or_default();
    if !kit::confirm(ctx, "Save this memory?", &format!("It is stored{place} on {}.", server.shown()), "Save").await? {
        return Ok(After::Stay);
    }
    let mut body = json!({"content": content, "importance": importance});
    if !title.is_empty() {
        body["title"] = json!(title);
    }
    server.call("/memories", Some(body)).await?;
    Ok(After::Left("Memory saved".into()))
}

impl App for Memories {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "search-memories" => json!({"kind": "list", "search": "remote", "query": ""}),
            "add-memory" => json!({"kind": "form"}),
            _ => json!({"kind": "working"}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "working" {
            let server = Server::find(payload).await?;
            let body = server.call("/agent/working-memory", None).await?;
            *screen = json!({
                "kind": "working", "exists": body["exists"], "content": ui::bounded(text(&body, "content"), 300_000), "date": show(&body["date"]),
                "file": show(&body["file_path"]), "server": server.shown(), "space": server.space,
            });
        } else if screen["kind"] == "list" {
            let server = Server::find(payload).await?;
            let query = text(screen, "query").trim().to_owned();
            let rows: Vec<Value> = if query.is_empty() {
                let body = server.call("/memories?limit=15", None).await?;
                let found = body["memories"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
                found.iter().take(15).map(|raw| memory(raw, None)).collect()
            } else {
                let body = server.call("/memories/search", Some(json!({"query": query, "limit": 15, "mode": "fast"}))).await?;
                let found = body.as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
                found.iter().take(15).map(|hit| memory(&hit["memory"], Some(hit["similarity_score"].as_f64().unwrap_or(0.0)))).collect()
            };
            screen["rows"] = json!(rows);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "memory" => return draw_memory(&screen["memory"], view),
            "working" => return draw_working(screen, view),
            "form" => return draw_form(view),
            _ => {}
        }
        let (searching, above, now) = (!text(screen, "query").is_empty(), relevant(screen).len(), Utc::now().timestamp_millis());
        let rows = kit::array(&screen["rows"]).iter().enumerate().map(|(at, row)| {
            let mut ids = vec![view.action("View Memory", "view", at)];
            ids.extend(actions(view, row, &json!(at)));
            if above > 0 {
                ids.insert(2, view.action(&format!("Copy All Above 50% ({above})"), "copy-relevant", Value::Null));
            }
            ids.push(refresh(view));
            let score = row["score"].as_f64();
            let first = kit::array(&row["labels"]).first().map(show).filter(|_| searching).unwrap_or_default();
            let extras = match score {
                Some(score) => vec![first, percent(score), age(&row["created"], now)],
                None => vec![if row["favorite"] == true { "★" } else { "" }.into(), show(&row["time"])],
            };
            let id = format!("{at}-{}", text(row, "id"));
            let look = if searching { icon(symbol(text(row, "type")), tint(score.unwrap_or(0.0))) } else { icon("document", "secondaryText") };
            Row { id: &id, title: text(row, "title"), subtitle: &ui::clean_line(text(row, "content"), 120), icon: look, extras, actions: ids }.build()
        });
        let rows: Vec<Value> = rows.collect();
        let props = kit::props(screen, "Search your knowledge base...", false);
        if rows.is_empty() {
            let ids = [refresh(view)];
            let empty = if searching { kit::nothing("No Memories Found", "Try other words.", &ids) } else { kit::nothing("No Memories Yet", "Save one with the command Add Memory.", &ids) };
            return ("Memories".into(), kit::list(vec![empty], props));
        }
        let title = match (searching, above) {
            (false, _) => format!("Recent Memories ({})", rows.len()),
            (true, 0) => format!("Results ({})", rows.len()),
            (true, _) => format!("Results ({}, {above} above 50%)", rows.len()),
        };
        ("Memories".into(), kit::list(vec![ui::section(&title, rows)], props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let row = data.as_u64().and_then(|at| usize::try_from(at).ok()).and_then(|at| kit::array(&screen["rows"]).get(at));
        match verb {
            "view" => return Ok(row.map_or(After::Stay, |row| After::Push(json!({"kind": "memory", "memory": row})))),
            "copy-content" => {
                let holder = row.unwrap_or(if screen["kind"] == "memory" { &screen["memory"] } else { screen });
                kit::copy_text(ctx, text(holder, "content")).await?;
                return Ok(After::Said("Copied the content".into()));
            }
            "copy-relevant" => {
                let found = relevant(screen);
                let part = |row: &&Value| {
                    let title = text(row, "title");
                    let title = if title.is_empty() { "Untitled" } else { title };
                    format!("## {title} ({})\n\n{}", percent(row["score"].as_f64().unwrap_or(0.0)), text(row, "content"))
                };
                let parts: Vec<String> = found.iter().map(part).collect();
                kit::copy_text(ctx, &parts.join("\n\n---\n\n")).await?;
                return Ok(After::Said(format!("Copied {} memories", parts.len())));
            }
            "app" => kit::launch(ctx, data.as_str().unwrap_or_default(), "Nowledge Mem could not be opened. Is it installed on this computer?").await?,
            "save" => return save(ctx, payload).await,
            _ => {}
        }
        Ok(After::Stay)
    }
}

/// Opens the briefing in the program for Markdown files.
async fn edit(ctx: &ExtensionContext, payload: &Value) -> Result<(), Fault> {
    let server = Server::find(payload).await?;
    if let Some(space) = server.space.as_ref().filter(|space| !space.eq_ignore_ascii_case("default")) {
        return Err(Fault::titled("Only for the Default Space", format!("This command edits ~/ai-now/memory.md. Edit the Working Memory of \"{space}\" in the Nowledge Mem app.")));
    }
    if !server.is_local() {
        return Err(Fault::titled("Only on This Computer", format!("This command edits a file on this computer, but the settings point to {}.", server.shown())));
    }
    let path = kit::home().ok_or("The home folder of this user was not found")?.join("ai-now").join("memory.md");
    if !tokio::fs::metadata(&path).await.is_ok_and(|file| file.is_file()) {
        return Err(Fault::titled("No Working Memory Yet", "Turn on Background Intelligence in Nowledge Mem. It then writes the daily briefing."));
    }
    kit::launch(ctx, &path.to_string_lossy(), "The file could not be opened").await?;
    Ok(())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "edit-working-memory" {
        return kit::serve(&Memories, ctx, command, op, payload, state).await;
    }
    if op != kit::RUN {
        return Ok(sdk::unchanged());
    }
    edit(ctx, payload).await?;
    Ok(sdk::no_view(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(preferences: Value, file: Value) -> Server {
        Server::from(&json!({"preferences": preferences}), &file).unwrap()
    }

    #[test]
    fn a_saved_key_stays_with_its_server() {
        let file = json!({"apiUrl": "https://mem.example.com/", "apiKey": "nmem_file", "space": "Work"});
        let own = server(json!({}), file.clone());
        assert_eq!((own.shown().as_str(), own.key.as_deref(), own.space.as_deref()), ("https://mem.example.com", Some("nmem_file"), Some("Work")));
        assert_eq!(server(json!({"serverUrl": "http://127.0.0.1:14242"}), file.clone()).key, None);
        assert_eq!(server(json!({"serverUrl": "https://mem.example.com.evil.org"}), file.clone()).key, None);
        let set = server(json!({"serverUrl": "http://10.0.0.2:14242/", "apiKey": " nmem_set ", "space": "Home"}), file);
        assert_eq!((set.key.as_deref(), set.space.as_deref(), set.is_local()), (Some("nmem_set"), Some("Home"), false));
        // Without an address the file means the usual server on this computer.
        assert_eq!(server(json!({"serverUrl": DEFAULT}), json!({"apiKey": "k"})).key.as_deref(), Some("k"));
        assert!(server(json!({}), Value::Null).is_local());
        for bad in ["file:///etc", "nowhere", "http://user:pw@host", "http://host/?a=1"] {
            assert!(Server::from(&json!({"preferences": {"serverUrl": bad}}), &Value::Null).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn memories_of_any_shape_can_be_read() {
        let hit = memory(&json!({"id": "a", "title": "Заметка 🧠", "content": "x\u{0}y", "labels": ["one", 2]}), Some(0.82));
        assert_eq!((&hit["content"], &hit["labels"]), (&json!("xy"), &json!(["one", "2"])));
        assert!(memory(&Value::Null, None)["id"] == "");
        assert_eq!((percent(0.826), percent(f64::MAX), relevance(0.7)), ("83%".into(), "100%".into(), "Strong"));
    }

    #[test]
    fn ages_are_short() {
        let now = 1_800_000_000_000;
        let at = |days: i64| json!(chrono::DateTime::from_timestamp_millis(now - days * 86_400_000).unwrap().to_rfc3339());
        assert_eq!([age(&at(-3), now), age(&at(0), now), age(&at(1), now), age(&at(29), now)], ["Today", "Today", "Yesterday", "29d ago"]);
        assert!(age(&at(200), now).len() >= 5);
        assert_eq!(age(&json!("soon"), now), "");
    }

    #[test]
    fn only_plain_ids_reach_the_app() {
        assert_eq!(app_link("a-1_B").as_deref(), Some("nowledgemem://memory/a-1_B"));
        for bad in ["", "../x", "a b", "a?b", "я"] {
            assert_eq!(app_link(bad), None, "{bad}");
        }
    }
}
