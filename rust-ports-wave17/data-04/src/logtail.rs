//! Searches the logs of Better Stack Telemetry, which was called Logtail before.
//! Documentation: https://betterstack.com/docs/logs/api/
mod sql;

use crate::{
    input,
    kit::{self, array, fact, given, tag, tagged, text, App, After, Fact, Fault, Page, Row, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://telemetry.betterstack.com";
const DOCS: &str = "https://betterstack.com/docs/logs/api/getting-started/";
const STORE: &str = "logtail";
/// The interface always wants a time range.
const RANGES: [(&str, &str); 5] = [("now-1h", "Last Hour"), ("now-6h", "Last 6 Hours"), ("now-24h", "Last 24 Hours"), ("now-168h", "Last 7 Days"), ("now-720h", "Last 30 Days")];
const COLORS: [(&str, &str); 9] = [
    ("blue", "Blue"),
    ("green", "Green"),
    ("magenta", "Magenta"),
    ("orange", "Orange"),
    ("purple", "Purple"),
    ("red", "Red"),
    ("yellow", "Yellow"),
    ("primaryText", "Primary Text"),
    ("secondaryText", "Secondary Text"),
];

fn level_color(level: &str) -> &'static str {
    match level.to_lowercase().as_str() {
        "error" => "red",
        "warn" | "warning" => "orange",
        "info" => "primaryText",
        "debug" => "blue",
        "trace" => "purple",
        _ => "secondaryText",
    }
}

/// A text without the codes that colour it in a terminal.
fn without_colors(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.next_if_eq(&'[').is_some() {
            while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
        } else if c != '\u{1b}' {
            out.push(c);
        }
    }
    ui::bounded(&out, 100_000)
}

/// The value of `a.b`: a key of that name, or the field b inside a.
fn field(log: &Value, name: &str) -> String {
    let found = log.get(name).filter(|value| !value.is_null()).or_else(|| name.split('.').try_fold(log, |inner, part| inner.get(part)));
    match found {
        Some(value @ (Value::Object(_) | Value::Array(_))) => ui::clean_line(&value.to_string(), 1000),
        Some(value) => kit::show(value),
        None => String::new(),
    }
}

fn first(log: &Value, names: &[&str]) -> String {
    names.iter().map(|name| field(log, name)).find(|value| !value.is_empty()).unwrap_or_default()
}

/// A time of the database, which may come without its zone.
fn utc(raw: &str) -> String {
    let raw = raw.trim();
    let zoned = if raw.ends_with('Z') || raw.contains('+') { raw.to_owned() } else { format!("{}Z", raw.replacen(' ', "T", 1)) };
    chrono::DateTime::parse_from_rfc3339(&zoned).map(|at| at.to_utc().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

/// A row of the answer, with the message apart. Logs without a message are left out, as before.
fn entry(row: &Value) -> Option<Value> {
    let raw = match &row["raw"] {
        Value::String(raw) => serde_json::from_str(raw).ok()?,
        other => other.clone(),
    };
    let message = match &raw["message"] {
        Value::String(message) => without_colors(message),
        Value::Null => return None,
        other => other.to_string(),
    };
    let at = utc(text(row, "dt"));
    (!message.trim().is_empty()).then(|| json!({"message": message, "raw": raw, "at": at}))
}

/// The tags in the store, without entries that something else has damaged.
fn tags(saved: &Value) -> Vec<Value> {
    array(&saved["tags"]).iter().filter(|tag| !text(tag, "key").is_empty()).cloned().collect()
}

struct Logtail<'a> {
    command: &'a str,
}

impl Logtail<'_> {
    fn logs(screen: &Value, query: &str) -> Value {
        let range = Some(text(screen, "range")).filter(|range| !range.is_empty()).unwrap_or("now-24h");
        json!({"kind": "logs", "server": true, "key": screen["key"], "query": query, "range": range, "source": screen["source"]})
    }

    fn key(screen: &Value) -> Result<&str, Fault> {
        let key = text(screen, "key").trim();
        if key.is_empty() {
            return Err(Fault::setup("API Token Missing", "Create a Telemetry API token at Better Stack and enter it in the settings.", Some(("Open the API Docs", DOCS))));
        }
        Ok(key)
    }

    fn judged(reply: web::Reply) -> Result<Value, Fault> {
        match reply.status {
            401 => Err(Fault::setup("Invalid API Token", "Better Stack did not accept the API token. Check it in the settings.", Some(("Open the API Docs", DOCS)))),
            403 => Err(Fault::setup("No Access", "This API token may not read logs. A global token also needs access to the Query API.", Some(("Open the API Docs", DOCS)))),
            _ => kit::judge(reply, "Better Stack"),
        }
    }

    async fn sources(screen: &Value) -> Result<Vec<Value>, Fault> {
        let key = Self::key(screen)?;
        let mut all = vec![];
        for page in 1..=8 {
            let address = kit::address(&format!("{SITE}/api/v7/sources"), &[("per_page", "250"), ("sort", "name"), ("page", &page.to_string())]);
            let answer = Self::judged(kit::read(|| web::Request::get(&address).bearer(key).limit(16 * 1024 * 1024)).await?)?;
            // The answer also has the token of every source, which is not kept.
            all.extend(array(&answer["data"]).iter().filter_map(|source| {
                let id = kit::id(&source["id"]);
                (!id.is_empty()).then(|| json!({"id": id, "name": ui::clean_line(text(&source["attributes"], "name"), 200)}))
            }));
            if !answer["pagination"]["next"].is_string() {
                break;
            }
        }
        Ok(all)
    }

    /// Asks which source to search, unless there is only one.
    async fn choose(screen: &mut Value) -> Result<bool, Fault> {
        let mut all = Self::sources(screen).await?;
        if all.len() == 1 {
            screen["source"] = all.remove(0);
            return Ok(true);
        }
        screen["sources"] = json!(all);
        Ok(false)
    }

    async fn search(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let saved = sdk::read_store(ctx, STORE).await?;
        screen["default"] = saved["defaultSource"].clone();
        Self::key(screen)?;
        let mut by_default = false;
        if !screen["source"].is_object() {
            if screen["searching"] == true && screen["sources"].is_array() {
                return Ok(());
            }
            by_default = saved["defaultSource"].is_string();
            if by_default {
                screen["source"] = json!({"id": saved["defaultSource"], "name": ""});
            } else if !Self::choose(screen).await? {
                return Ok(());
            }
        }
        let mut reply = Self::ask(screen).await?;
        if reply.status == 404 && by_default {
            // The default source does not exist any more.
            screen["source"] = Value::Null;
            if !Self::choose(screen).await? {
                return Ok(());
            }
            reply = Self::ask(screen).await?;
        }
        (screen["rows"], screen["problem"]) = (json!([]), Value::Null);
        if matches!(reply.status, 400 | 404 | 422) {
            let said = reply.json().map(|answer| kit::show(&answer["errors"])).unwrap_or_default();
            let said = if said.is_empty() { format!("Better Stack answered with HTTP {}.", reply.status) } else { ui::clean_line(&said, 600) };
            // Stays on this screen, where the time range can be changed.
            screen["problem"] = json!(said);
            return Ok(());
        }
        let answer = Self::judged(reply)?;
        let rows = &answer["data"]["attributes"]["rows"];
        if !rows.is_array() {
            return Err(Fault::titled("Unexpected Answer", "Better Stack answers in another form than before."));
        }
        screen["rows"] = array(rows).iter().filter_map(entry).collect();
        Ok(())
    }

    async fn ask(screen: &Value) -> Result<web::Reply, Fault> {
        let key = Self::key(screen)?;
        let body = json!({"source_id": screen["source"]["id"], "source_type": "logs", "query": sql::select(text(screen, "query")), "start_time": screen["range"]});
        Ok(kit::read(|| web::Request::post(format!("{SITE}/api/v3/query"), body.clone()).bearer(key).limit(24 * 1024 * 1024).timeout(40)).await?)
    }

    fn source_rows(screen: &Value, view: &mut View) -> Vec<Value> {
        let (sources, _) = kit::window(screen, array(&screen["sources"]).iter(), |source| text(source, "name").to_owned());
        sources
            .into_iter()
            .map(|source| {
                let (id, name) = (text(source, "id"), text(source, "name"));
                let default = screen["default"] == id;
                let mut actions = vec![view.action("Query by Source", "source", source.clone())];
                actions.push(if default { view.action("Remove Default", "default", Value::Null) } else { view.action("Set Default", "default", id) });
                let accessories = if default { vec![tag("Default", "blue")] } else { vec![] };
                Row { id, title: name, icon: kit::icon("drive", "blue"), accessories, actions, ..Row::default() }.build()
            })
            .collect()
    }

    fn log_actions(view: &mut View, log: &Value, copy_raw: String) -> Vec<String> {
        let host = first(&log["raw"], &["host", "context.hostname", "hostname"]);
        let message = text(log, "message");
        let mut actions = vec![];
        if !host.is_empty() {
            actions.push(kit::copy(view, "Copy Host", &host, "Copied the host"));
            kit::key(view, &["cmd"], "h");
        }
        actions.push(kit::copy(view, "Copy Message", message, "Copied the message"));
        kit::key(view, &["cmd"], "m");
        actions.push(view.action("Query for Message", "query", sql::for_message(message)));
        kit::key(view, &["cmd", "shift"], "f");
        actions.push(copy_raw);
        actions
    }

    fn draw_logs(screen: &Value, view: &mut View) -> Page {
        if !screen["source"].is_object() {
            let mut children = Self::source_rows(screen, view);
            if children.is_empty() {
                children.push(kit::nothing(screen, "No Sources", "Better Stack has no source of logs in your teams.", &[]));
            }
            return Page::new("Select a Source", kit::searchable(screen, "Select a source to query", false, children));
        }
        let query = text(screen, "query");
        let sources = view.action("View Sources", "push", kit::listing("sources", json!({"key": screen["key"], "range": screen["range"]})));
        kit::key(view, &["cmd"], "s");
        let mut shared = vec![sources];
        if !query.is_empty() {
            shared.push(view.action("Save Query", "save", query));
            kit::key(view, &["cmd", "shift"], "s");
        }
        shared.push(kit::refresh(view));
        let mut rows = vec![];
        for (at, log) in array(&screen["rows"]).iter().enumerate() {
            let raw = &log["raw"];
            let level = Some(first(raw, &["log.level", "level", "severity"])).filter(|level| !level.is_empty()).unwrap_or_else(|| "info".into());
            let mut actions = vec![view.action("Show Details", "details", at)];
            let copy_raw = view.action("Copy Raw Log", "raw", at);
            actions.extend(Self::log_actions(view, log, copy_raw));
            actions.extend_from_slice(&shared);
            let accessories = vec![tag(&level, level_color(&level)), kit::note(first(raw, &["host", "context.hostname", "hostname"])), kit::note(kit::moment(text(log, "at"), "%b %-d %H:%M:%S"))];
            rows.push(Row { id: &format!("log-{at}"), title: text(log, "message"), accessories, actions, ..Row::default() }.build());
        }
        let mut children = vec![if let Some(problem) = screen["problem"].as_str() {
            ui::empty("List.EmptyView", "Query Not Run", problem, &shared)
        } else if rows.is_empty() {
            ui::empty("List.EmptyView", "No Logs Found", "Choose a longer time range in the menu, or change the query.", &shared)
        } else {
            let title = if query.is_empty() { "Logs".to_owned() } else { format!("Logs for {}", ui::clean_line(query, 80)) };
            ui::section(&title, rows)
        }];
        children.push(view.dropdown("Time Range", text(screen, "range"), "range", RANGES.into_iter()));
        let name = text(&screen["source"], "name");
        Page::new(if name.is_empty() { "Query Logs" } else { name }, kit::searchable(screen, "Search logs, or level=error AND host:web", false, children))
    }

    fn draw_log(screen: &Value, view: &mut View) -> Page {
        let log = &screen["log"];
        let raw = &log["raw"];
        let level = first(raw, &["log.level", "level", "severity"]);
        let color = level_color(&level);
        let mut facts = vec![
            tagged("Log Level", level, color),
            fact("Logtail App", first(raw, &["_app", "app"])),
            fact("Host", first(raw, &["host", "context.hostname", "hostname"])),
            fact("Timestamp", text(log, "at")),
            Fact::Line,
        ];
        facts.extend(array(&screen["tags"]).iter().map(|one| tagged(text(one, "label"), field(raw, text(one, "key")), text(one, "color"))));
        let copy_raw = view.action("Copy Raw Log", "raw", Value::Null);
        let actions = Self::log_actions(view, log, copy_raw);
        Page::new("Log Details", kit::detail(&kit::fenced(text(log, "message")), facts, actions))
    }

    fn draw_tags(screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Metadata Tag", "push", json!({"kind": "tag", "nested": true}));
        kit::key(view, &["cmd"], "n");
        let (tags, hidden) = kit::window(screen, array(&screen["tags"]).iter(), |tag| format!("{} {}", text(tag, "label"), text(tag, "key")));
        let mut rows = vec![];
        for tag in tags {
            let key = text(tag, "key");
            let edit = view.action("Edit Metadata Tag", "push", json!({"kind": "tag", "nested": true, "tag": tag}));
            let remove = kit::danger(view, "Remove Metadata Tag", "remove-tag", key);
            let icon = kit::icon("circle-filled", text(tag, "color"));
            rows.push(Row { id: key, title: text(tag, "label"), subtitle: key, icon, actions: vec![edit, remove, add.clone()], ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "No Metadata Tags", "A tag shows one field of a log in its details.", &[add]));
        }
        Page::new("Metadata Tags", kit::searchable(screen, "Search metadata tags", hidden, rows))
    }

    fn draw_tag(screen: &Value, view: &mut View) -> Page {
        let tag = &screen["tag"];
        let start = |name: &str| json!(text(tag, name));
        let color = Some(text(tag, "color")).filter(|color| !color.is_empty()).unwrap_or("secondaryText");
        let fields = vec![
            kit::describe("", "A metadata tag shows one field of a log in its details."),
            kit::field("TextField", "key", "Key", screen, start("key"), json!({"required": true, "placeholder": "Name of the field, such as fly.app.name"})),
            kit::field("TextField", "label", "Label (optional)", screen, start("label"), json!({"placeholder": "A friendlier name"})),
            kit::field("Dropdown", "color", "Color (optional)", screen, json!(color), json!({"options": COLORS})),
        ];
        let mut actions = vec![view.submit("Save Metadata Tag", "save-tag", Value::Null)];
        kit::link(view, &mut actions, "Open Logtail API Docs", DOCS);
        Page::new(if tag.is_object() { "Edit Metadata Tag" } else { "Add Metadata Tag" }, kit::form(fields, actions))
    }

    fn draw_queries(screen: &Value, view: &mut View) -> Page {
        let queries = kit::strings(&screen["queries"]);
        let (found, hidden) = kit::window(screen, queries.iter(), |query| (*query).clone());
        let mut rows = vec![];
        for query in found {
            let run = view.action("Query", "query", query.as_str());
            let remove = kit::danger(view, "Remove Query", "remove-query", query.as_str());
            kit::key(view, &["cmd"], "delete");
            rows.push(Row { id: query, title: query, icon: json!("raycast-magnifying-glass"), actions: vec![run, remove], ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "No Saved Queries", "Save a query in “Query Logs” to find it here.", &[]));
        }
        Page::new("Saved Queries", kit::searchable(screen, "Search saved queries", hidden, rows))
    }

    async fn save_tag(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = ui::clean_line(given(payload, "key"), 200);
        if key.is_empty() {
            return Err(kit::invalid(screen, payload, &[("key", "Enter the name of a field".into())]));
        }
        let label = Some(ui::clean_line(given(payload, "label"), 200)).filter(|label| !label.is_empty()).unwrap_or_else(|| key.clone());
        let color = COLORS.iter().map(|(color, _)| *color).find(|color| *color == given(payload, "color")).unwrap_or("secondaryText");
        let new = json!({"key": key, "label": label, "color": color});
        let old = text(&screen["tag"], "key").to_owned();
        let free = kit::change(ctx, STORE, move |saved| {
            let mut all = tags(saved);
            if all.iter().any(|tag| text(tag, "key") == key && key != old) {
                return Ok(false);
            }
            match all.iter_mut().find(|tag| !old.is_empty() && text(tag, "key") == old) {
                Some(tag) => *tag = new,
                None => all.push(new),
            }
            keep(saved, "tags", json!(all));
            Ok(true)
        })
        .await?;
        if !free {
            return Err(kit::invalid(screen, payload, &[("key", "There is a tag for this field already".into())]));
        }
        if screen["nested"] == true {
            return kit::done("Metadata tag saved", "");
        }
        Ok(After::Next(kit::listing("tags", json!({})), "Metadata tag saved".into(), String::new()))
    }
}

/// Sets one entry of the store, which is an object from then on.
fn keep(saved: &mut Value, name: &str, value: Value) {
    if !saved.is_object() {
        *saved = json!({});
    }
    saved[name] = value;
}

impl App for Logtail<'_> {
    fn home(&self, payload: &Value) -> Value {
        let key = json!({"key": text(&payload["preferences"], "logtailApiKey")});
        match self.command {
            "saved-queries" => kit::listing("queries", key),
            "metadata" => kit::listing("tags", json!({})),
            "add-metadata" => json!({"kind": "tag"}),
            _ => Self::logs(&key, ""),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "logs" => return Self::search(ctx, screen).await,
            "sources" => {
                screen["default"] = sdk::read_store(ctx, STORE).await?["defaultSource"].clone();
                screen["sources"] = json!(Self::sources(screen).await?);
            }
            "log" | "tags" => screen["tags"] = json!(tags(&sdk::read_store(ctx, STORE).await?)),
            "queries" => screen["queries"] = json!(kit::strings(&sdk::read_store(ctx, STORE).await?["queries"])),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "log" => Self::draw_log(screen, view),
            "tags" => Self::draw_tags(screen, view),
            "tag" => Self::draw_tag(screen, view),
            "queries" => Self::draw_queries(screen, view),
            "sources" => {
                let mut rows = Self::source_rows(screen, view);
                if rows.is_empty() {
                    rows.push(kit::nothing(screen, "No Sources", "Better Stack has no source of logs in your teams.", &[]));
                }
                Page::new("Sources", kit::searchable(screen, "Select a source to query", false, rows))
            }
            _ => Self::draw_logs(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let log = |screen: &Value| match data.as_u64() {
            Some(at) => screen["rows"].get(usize::try_from(at).unwrap_or(usize::MAX)).cloned().unwrap_or_default(),
            None => screen["log"].clone(),
        };
        match verb {
            "range" => {
                let range = given(payload, "value");
                if RANGES.iter().any(|(known, _)| *known == range) {
                    screen["range"] = json!(range);
                }
                Ok(After::Reload)
            }
            "source" if text(screen, "kind") == "logs" => {
                (screen["source"], screen["query"]) = (data, json!(""));
                Ok(After::Reload)
            }
            "source" => {
                screen["source"] = data;
                Ok(After::Next(Self::logs(screen, ""), "Source selected".into(), text(&screen["source"], "name").into()))
            }
            "default" => {
                let chosen = data.clone();
                kit::change(ctx, STORE, move |saved| {
                    keep(saved, "defaultSource", chosen);
                    Ok(())
                })
                .await?;
                let said = if data.is_null() { "Default source removed" } else { "Default source set" };
                screen["default"] = data;
                Ok(After::Said(said.into(), String::new()))
            }
            "details" => Ok(After::Push(json!({"kind": "log", "key": screen["key"], "range": screen["range"], "source": screen["source"], "log": log(screen)}))),
            "raw" => {
                input::copy(ctx, &log(screen)["raw"].to_string()).await?;
                Ok(After::Said("Copied the raw log".into(), String::new()))
            }
            "query" => Ok(After::Push(Self::logs(screen, data.as_str().unwrap_or_default()))),
            "save" => {
                kit::change(ctx, STORE, move |saved| {
                    let mut all = kit::strings(&saved["queries"]);
                    let query = data.as_str().unwrap_or_default().to_owned();
                    if !all.contains(&query) {
                        all.push(query);
                    }
                    keep(saved, "queries", json!(all));
                    Ok(())
                })
                .await?;
                Ok(After::Said("Query saved".into(), String::new()))
            }
            "remove-query" => {
                kit::change(ctx, STORE, move |saved| {
                    let all: Vec<String> = kit::strings(&saved["queries"]).into_iter().filter(|query| data != query.as_str()).collect();
                    keep(saved, "queries", json!(all));
                    Ok(())
                })
                .await?;
                kit::changed("Query removed", "")
            }
            "remove-tag" => {
                kit::change(ctx, STORE, move |saved| {
                    let all: Vec<Value> = tags(saved).into_iter().filter(|tag| tag["key"] != data).collect();
                    keep(saved, "tags", json!(all));
                    Ok(())
                })
                .await?;
                kit::changed("Metadata tag removed", "")
            }
            _ => Self::save_tag(ctx, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Logtail { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_are_read_from_their_rows() {
        let log = entry(&json!({"dt": "2026-11-16 10:00:01.25", "raw": "{\"message\":\"\\u001b[31mОй 😀\\u001b[0m\",\"log.level\":\"error\",\"context\":{\"hostname\":\"web-1\"}}"})).unwrap();
        assert_eq!((text(&log, "message"), text(&log, "at")), ("Ой 😀", "2026-11-16T10:00:01.250Z"));
        let raw = &log["raw"];
        assert_eq!((first(raw, &["host", "context.hostname"]), field(raw, "log.level"), field(raw, "context"), field(raw, "a.b")), ("web-1".into(), "error".into(), "{\"hostname\":\"web-1\"}".into(), String::new()));
        for nothing in [json!({"raw": "{}"}), json!({"raw": "no json"}), json!({"raw": {"message": " "}}), json!(5), json!({"raw": "[1]"})] {
            assert_eq!(entry(&nothing), None);
        }
        assert_eq!(entry(&json!({"raw": {"message": {"a": 1}}})).unwrap()["message"], "{\"a\":1}");
        assert_eq!((utc("2026-11-16T10:00:01Z"), utc("x")), ("2026-11-16T10:00:01.000Z".into(), String::new()));
    }

    #[test]
    fn a_damaged_store_becomes_usable_again() {
        let mut saved = json!([1]);
        keep(&mut saved, "tags", json!([{"key": "a"}, 5, {"label": "x"}]));
        assert_eq!(tags(&saved).len(), 1);
        assert_eq!((level_color("WARN"), level_color("fatal")), ("orange", "secondaryText"));
    }
}
