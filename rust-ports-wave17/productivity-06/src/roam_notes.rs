//! Notes on their way to Roam: templates, what a template makes of a text, and the outbox.
//!
//! A note is written into the outbox before it is sent, marked as unconfirmed. Only an answer from
//! Roam changes that mark. So a lost answer, or a computer that goes off, never leads to a second copy.
use crate::{
    kit,
    roam_api::{self as api, Failure, Graph},
    stamp,
};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const TEMPLATES: &str = "templates";
const OUTBOX: &str = "outbox";
const MAX_NOTES: usize = 500;
const MAX_SYNCED: usize = 100;
const MAX_RETRIES: i64 = 10;
/// The id of the template that is there before the user makes one.
pub const BUILTIN: &str = "__builtin__";
/// The default of the retired setting for a template.
const OLD_DEFAULT: &str = "- from [[Raycast]] at {date} \n  - {content}";

// ---- Templates ----

pub fn builtin() -> Value {
    json!({"id": BUILTIN, "name": "Default Template", "graph": "", "page": "", "nest": "[[Tezbar]]", "tags": [], "text": "- {time} {content} {tags}"})
}

pub struct Templates {
    pub saved: Vec<Value>,
    /// The id of the template for Instant Capture.
    pub instant: String,
}

impl Templates {
    /// The user's templates. One from the retired setting becomes the first of them, once.
    pub async fn load(ctx: &ExtensionContext, payload: &Value) -> Result<Self, String> {
        let store = sdk::read_store(ctx, TEMPLATES).await?;
        let read = |store: &Value| Templates { saved: kit::list(&store["templates"]).to_vec(), instant: ui::text(store, "instant").to_owned() };
        let old = ui::bounded(ui::text(&payload["preferences"], "quickCaptureTemplate"), 20_000);
        let bare = |text: &str| text.split_whitespace().collect::<String>();
        if store["templates"].is_array() || old.trim().is_empty() || bare(&old) == bare(OLD_DEFAULT) {
            return Ok(read(&store));
        }
        let mut template = builtin();
        if let Some(template) = template.as_object_mut() {
            template.extend([("nest".to_owned(), json!("")), ("text".to_owned(), json!(old))]);
        }
        change(ctx, move |saved, _| saved.push(template)).await?;
        Ok(read(&sdk::read_store(ctx, TEMPLATES).await?))
    }

    /// The templates to choose from: the user's, or the one that is built in.
    pub fn all(&self) -> Vec<Value> {
        if self.saved.is_empty() { vec![builtin()] } else { self.saved.clone() }
    }

    /// The template and the graph for a capture without questions: the chosen template, or the only
    /// one when it leaves no doubt about the graph.
    pub fn resolve(&self, graphs: &[Graph]) -> Option<(Value, Graph)> {
        let all = self.all();
        let of = |template: &Value| graphs.iter().find(|graph| graph.name == ui::text(template, "graph")).cloned();
        let chosen = all.iter().find(|template| !self.instant.is_empty() && template["id"] == self.instant.as_str());
        if let Some((template, graph)) = chosen.and_then(|template| Some((template.clone(), of(template)?))) {
            return Some((template, graph));
        }
        let [only] = all.as_slice() else { return None };
        let graph = match graphs {
            [graph] if ui::text(only, "graph").is_empty() => graph.clone(),
            _ => of(only)?,
        };
        Some((only.clone(), graph))
    }
}

/// Changes the templates and the id of the one for Instant Capture.
pub async fn change(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>, &mut String) + Send + 'static) -> Result<(), String> {
    let saved = sdk::update_store(ctx, TEMPLATES, move |store| {
        let (mut templates, mut instant) = (kit::list(&store["templates"]).to_vec(), ui::text(store, "instant").to_owned());
        change(&mut templates, &mut instant);
        *store = json!({"templates": templates, "instant": instant});
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| "Could not save the templates on this computer".into())
}

/// The tags of a template, and today's page when the note goes somewhere else and the setting asks for it.
pub fn tags(template: &Value, today: bool, now: DateTime<Local>) -> Vec<String> {
    let mut tags: Vec<String> = kit::list(&template["tags"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    if today && !ui::text(template, "page").is_empty() {
        tags.push(stamp::daily_title(now.date_naive()));
    }
    unique(tags)
}

pub fn unique(tags: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = vec![];
    for tag in tags {
        if !tag.is_empty() && !kept.contains(&tag) {
            kept.push(tag);
        }
    }
    kept
}

/// Puts values for the names in braces. `value` gets the name; an unknown one stays as it is.
fn fill(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let inner = &rest[open + 1..];
        let known = inner.find('}').and_then(|close| Some((value(&inner[..close])?, &inner[close + 1..])));
        match known {
            Some((value, after)) => {
                out.push_str(&value);
                rest = after;
            }
            None => {
                out.push('{');
                rest = inner;
            }
        }
    }
    out + rest
}

/// What a template makes of a text. A template that does not start with "- " is not used: the text
/// goes to Roam as it is, with its tags.
pub fn compose(content: &str, template: &str, tags: &[String], now: DateTime<Local>) -> String {
    let suffix: String = tags.iter().map(|tag| format!(" #[[{tag}]]")).collect();
    if !template.starts_with("- ") {
        return format!("{content}{suffix}");
    }
    let value = |content: &str, name: &str| {
        let lower = name.to_lowercase();
        Some(match lower.as_str() {
            "content" => content.to_owned(),
            "time" => now.format("%H:%M").to_string(),
            "today" => format!("[[{}]]", stamp::daily_title(now.date_naive())),
            "tags" => suffix.trim_start().to_owned(),
            _ if lower.starts_with("date") => {
                let format = name.get(4..)?;
                let format = format.strip_prefix(':').unwrap_or(format);
                stamp::stamp(if format.is_empty() { "HH:mm" } else { format }, now.fixed_offset())
            }
            _ => return None,
        })
    };
    let (first, more) = content.split_once('\n').map_or((content, None), |(first, more)| (first, Some(more)));
    let mut lines = vec![];
    for line in template.lines() {
        // What follows the text in the template, such as tags, stays with the first line of the text.
        lines.push(fill(line, |name| value(first, name)));
        if let Some(more) = more.filter(|_| line.to_lowercase().contains("{content}")) {
            lines.extend(more.lines().map(str::to_owned));
        }
    }
    // Old templates used one space for each level; Roam needs two.
    if lines.iter().any(|line| line.starts_with(" - ")) {
        for line in &mut lines {
            let depth = line.len() - line.trim_start_matches(' ').len();
            if line[depth..].starts_with("- ") {
                line.insert_str(0, &" ".repeat(depth));
            }
        }
    }
    if let Some(line) = lines.first_mut().filter(|_| !template.to_lowercase().contains("{tags}")) {
        line.push_str(&suffix);
    }
    lines.join("\n")
}

// ---- The outbox ----

pub struct Note {
    pub content: String,
    pub template: String,
    pub name: String,
    pub page: String,
    pub nest: String,
    pub tags: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Sent,
    /// The note waits in the outbox.
    Waits(String),
    Unsure(String),
    Refused(String),
}

pub async fn outbox(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    kit::read_list(ctx, OUTBOX, "notes").await
}

pub async fn change_outbox<T: Send + 'static>(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) -> T + Send + 'static) -> Result<T, String> {
    kit::change_list(ctx, OUTBOX, "notes", change).await
}

/// Forgets the oldest delivered notes. A note that was not delivered is never dropped.
fn tidy(notes: &mut Vec<Value>) {
    let mut synced = 0;
    let room = MAX_SYNCED.min(MAX_NOTES.saturating_sub(notes.iter().filter(|note| note["status"] != "synced").count()));
    notes.retain(|note| {
        synced += usize::from(note["status"] == "synced");
        note["status"] != "synced" || synced <= room
    });
}

/// Sends a note that is already in the outbox and writes down what became of it.
async fn send(ctx: &ExtensionContext, graph: &Graph, note: &Value, automatic: bool) -> Outcome {
    let sent = api::append(graph, &note["page"], ui::text(note, "text"), ui::text(note, "nest")).await;
    let (status, outcome) = match sent {
        Ok(()) => ("synced", Outcome::Sent),
        Err(Failure::Later(reason)) => ("pending", Outcome::Waits(reason)),
        Err(Failure::Unsure(reason)) => ("unsure", Outcome::Unsure(reason)),
        Err(Failure::Refused(reason)) => ("failed", Outcome::Refused(reason)),
    };
    let error = match &outcome {
        Outcome::Sent => String::new(),
        Outcome::Waits(reason) | Outcome::Unsure(reason) | Outcome::Refused(reason) => reason.clone(),
    };
    let retries = note["retries"].as_i64().unwrap_or(0) + i64::from(automatic && status != "synced");
    // When this cannot be saved, the note stays marked as unconfirmed and is not sent by itself.
    let _ = mark(ctx, ui::text(note, "id"), json!({"status": status, "error": error, "retries": retries})).await;
    outcome
}

/// Changes one note of the outbox.
pub async fn mark(ctx: &ExtensionContext, id: &str, news: Value) -> Result<(), String> {
    let id = id.to_owned();
    let change = move |notes: &mut Vec<Value>| {
        if let (Some(note), Some(news)) = (notes.iter_mut().find(|note| note["id"] == id.as_str()).and_then(Value::as_object_mut), news.as_object()) {
            note.extend(news.clone());
            note.insert("updated".into(), json!(kit::now()));
        }
        tidy(notes);
    };
    change_outbox(ctx, change).await
}

const SENDING: &str = "Tezbar did not learn whether Roam took this note";

pub async fn capture(ctx: &ExtensionContext, graph: &Graph, note: Note) -> Result<Outcome, String> {
    let time = Local::now();
    let page = if note.page.is_empty() { json!({"daily-note-page": time.format("%m-%d-%Y").to_string()}) } else { json!(note.page) };
    let row = json!({
        "id": kit::new_id()?, "graph": graph.name, "content": note.content, "text": compose(&note.content, &note.template, &note.tags, time),
        "page": page, "nest": note.nest, "template": note.name, "created": kit::now(), "updated": kit::now(),
        "status": "unsure", "error": SENDING, "retries": 0,
    });
    let own = row.clone();
    let added = change_outbox(ctx, move |notes| {
        tidy(notes);
        let fits = notes.iter().filter(|note| note["status"] != "synced").count() < MAX_NOTES;
        if fits {
            notes.insert(0, own);
        }
        fits
    });
    if !added.await? {
        return Err("The outbox is full of notes that were not delivered. Send or delete some of them first.".into());
    }
    Ok(send(ctx, graph, &row, false).await)
}

/// Takes a note out of the queue for one sender. A note that is being sent, or was sent, is not taken.
async fn take(ctx: &ExtensionContext, id: &str, status: &str) -> Result<Option<Value>, String> {
    let (id, status) = (id.to_owned(), status.to_owned());
    let taken = change_outbox(ctx, move |notes| {
        let note = notes.iter_mut().find(|note| note["id"] == id.as_str() && note["status"] == status.as_str())?;
        let before = note.clone();
        note.as_object_mut()?.extend([("status".to_owned(), json!("unsure")), ("error".to_owned(), json!(SENDING))]);
        Some(before)
    });
    taken.await
}

/// The text of the first block a note makes.
fn first_block(text: &str) -> &str {
    let line = text.lines().next().unwrap_or_default().trim();
    line.strip_prefix("- ").unwrap_or(line).trim()
}

/// Whether an unconfirmed note is in the graph after all.
pub async fn arrived(ctx: &ExtensionContext, graph: &Graph, note: &Value) -> bool {
    let text = first_block(ui::text(note, "text"));
    // The clocks of this computer and of Roam may differ a little.
    let since = note["created"].as_i64().unwrap_or(i64::MAX).saturating_sub(5 * 60 * 1000);
    if note["status"] != "unsure" || !graph.read || text.is_empty() || !api::has_block(graph, text, since).await.unwrap_or(false) {
        return false;
    }
    mark(ctx, ui::text(note, "id"), json!({"status": "synced", "error": ""})).await.is_ok()
}

/// Sends one note again because the user asked for it.
pub async fn retry(ctx: &ExtensionContext, graph: &Graph, note: &Value) -> Result<Outcome, String> {
    let Some(note) = take(ctx, ui::text(note, "id"), ui::text(note, "status")).await? else {
        return Err("This note was sent in the meantime".into());
    };
    Ok(send(ctx, graph, &note, false).await)
}

#[derive(Default)]
pub struct Tally {
    pub synced: usize,
    pub failed: usize,
    pub pending: usize,
}

/// Sends every waiting note, the oldest of each graph first. A graph that cannot be reached is left
/// for later, so that its notes keep their order. Unconfirmed notes are for the user to decide.
pub async fn sync(ctx: &ExtensionContext, graphs: &[Graph]) -> Result<Tally, String> {
    let (mut tally, mut blocked, start) = (Tally::default(), vec![], Instant::now());
    for note in outbox(ctx).await?.iter().rev().filter(|note| note["status"] == "pending") {
        let (id, name) = (ui::text(note, "id"), ui::text(note, "graph").to_owned());
        if blocked.contains(&name) || start.elapsed() > Duration::from_secs(200) {
            continue;
        }
        let graph = graphs.iter().find(|graph| graph.name == name);
        let tired = note["retries"].as_i64().unwrap_or(0) >= MAX_RETRIES;
        let Some(graph) = graph.filter(|_| !tired) else {
            let reason = if tired { format!("Tried {MAX_RETRIES} times. {}", ui::text(note, "error")) } else { "This graph is not set up here any more".into() };
            mark(ctx, id, json!({"status": "failed", "error": reason})).await?;
            tally.failed += 1;
            continue;
        };
        let Some(note) = take(ctx, id, "pending").await? else { continue };
        match send(ctx, graph, &note, true).await {
            Outcome::Sent => tally.synced += 1,
            Outcome::Waits(_) => blocked.push(name),
            Outcome::Refused(_) => tally.failed += 1,
            Outcome::Unsure(_) => {
                tally.failed += 1;
                blocked.push(name);
            }
        }
    }
    tally.pending = outbox(ctx).await?.iter().filter(|note| note["status"] == "pending").count();
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn time() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 4, 3, 9, 5, 7).unwrap()
    }

    fn made(content: &str, template: &str, tags: &[&str]) -> String {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
        compose(content, template, &tags, time())
    }

    #[test]
    fn templates_are_filled_in() {
        assert_eq!(made("Купить чай", "- {time} {content} {tags}", &["Work", "A b"]), "- 09:05 Купить чай #[[Work]] #[[A b]]");
        assert_eq!(made("x", "- {{[[TODO]]}} {CONTENT} {today}", &[]), "- {{[[TODO]]}} x [[April 3rd, 2026]]");
        assert_eq!(made("x", "- {date:YYYY-MM-DD HH:mm:ss} {date} {content}", &["T"]), "- 2026-04-03 09:05:07 09:05 x #[[T]]");
        // Braces that the user typed are text.
        assert_eq!(made("{tags} {time} {", "- {content}", &[]), "- {tags} {time} {");
        assert_eq!(made("plain", "no list {content}", &["T"]), "plain #[[T]]");
        assert_eq!(made("", "- {content}", &[]), "- ");
    }

    #[test]
    fn several_lines_keep_the_tags_on_the_first() {
        assert_eq!(made("a\n  - b\nc", "- {content} {tags}", &["T"]), "- a #[[T]]\n  - b\nc");
        assert_eq!(made("note", "- from [[Raycast]] at {date} \n - {content}\n  - end", &["T"]), "- from [[Raycast]] at 09:05  #[[T]]\n  - note\n    - end");
    }

    #[test]
    fn todays_page_becomes_a_tag_only_elsewhere() {
        let template = json!({"page": "Ideas", "tags": ["a", "a"]});
        assert_eq!(tags(&template, true, time()), ["a", "April 3rd, 2026"]);
        assert_eq!(tags(&template, false, time()), ["a"]);
        assert!(tags(&builtin(), true, time()).is_empty());
    }

    #[test]
    fn instant_capture_needs_a_clear_graph() {
        let graph = |name: &str| Graph { name: name.into(), token: String::new(), read: true, append: true };
        let both = [graph("a"), graph("b")];
        let found = |templates: &Templates, graphs: &[Graph]| templates.resolve(graphs).map(|(template, graph)| (ui::text(&template, "id").to_owned(), graph.name));
        let mut templates = Templates { saved: vec![], instant: String::new() };
        assert_eq!(found(&templates, &both[..1]), Some((BUILTIN.into(), "a".into())));
        assert_eq!((found(&templates, &both), found(&templates, &[])), (None, None));
        templates.saved = vec![json!({"id": "1", "graph": "b"})];
        assert_eq!(found(&templates, &both), Some(("1".into(), "b".into())));
        assert_eq!(found(&templates, &both[..1]), None);
        templates.saved.push(json!({"id": "2", "graph": "a"}));
        assert_eq!(found(&templates, &both), None);
        templates.instant = "2".into();
        assert_eq!(found(&templates, &both), Some(("2".into(), "a".into())));
    }

    #[test]
    fn only_delivered_notes_are_forgotten() {
        let note = |status: &str| json!({"status": status});
        let mut notes = vec![note("pending")];
        notes.extend(std::iter::repeat_n(note("synced"), 150));
        notes.push(note("failed"));
        tidy(&mut notes);
        assert_eq!((notes.len(), &notes[0], &notes[101]), (102, &note("pending"), &note("failed")));
        let mut full: Vec<Value> = std::iter::repeat_n(note("unsure"), 520).chain([note("synced")]).collect();
        tidy(&mut full);
        assert_eq!(full.len(), 520);
    }

    #[test]
    fn the_first_block_is_found_again() {
        assert_eq!((first_block("- 09:05 a #[[T]] \n  - b"), first_block("plain\nx"), first_block("")), ("09:05 a #[[T]]", "plain", ""));
    }
}
