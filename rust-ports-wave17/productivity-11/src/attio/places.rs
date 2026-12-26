//! The smaller lists: lists, members, notes, objects and their attributes.
use super::api::{self, Client, PAGE};
use super::value;
use super::{export, records};
use crate::kit::{self, array, text, After, Errors, Fault, Page, Row, View};
use crate::net::part;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// The objects that every workspace has.
const STANDARD: [&str; 5] = ["people", "companies", "deals", "users", "workspaces"];

fn note(raw: &Value) -> Option<Value> {
    let id = text(&raw["id"], "note_id");
    let content = raw["content_markdown"].as_str().filter(|content| !content.is_empty()).or(raw["content_plaintext"].as_str()).unwrap_or_default();
    let note = json!({
        "id": id, "title": raw["title"], "content": content, "plain": raw["content_plaintext"], "created": raw["created_at"],
        "author": raw["created_by_actor"]["id"], "object": raw["parent_object"], "record": raw["parent_record_id"],
    });
    (!id.is_empty()).then_some(note)
}

/// The title, or the first line of the text.
fn note_title(note: &Value) -> String {
    let title = kit::line(text(note, "title"));
    if !title.is_empty() {
        return title;
    }
    let first = text(note, "plain").lines().map(kit::line).find(|line| !line.is_empty()).unwrap_or_else(|| "Untitled note".into());
    if first.chars().count() > 60 { first.chars().take(60).chain(['…']).collect() } else { first }
}

/// Attio sends notes in any order, so they are sorted here, and again with every page.
async fn notes(client: Client, screen: &mut Value, start: usize) -> Result<(), Fault> {
    let client = Arc::new(client);
    let found = client.list(&format!("notes?limit={PAGE}&offset={start}")).await?;
    screen["next"] = if found.len() < PAGE { Value::Null } else { json!(start + PAGE) };
    let new: Vec<Value> = found.iter().filter_map(note).collect();
    let mut parents = screen["parents"].as_object().cloned().unwrap_or_default();
    let mut wanted: Vec<(String, String)> = vec![];
    for note in &new {
        let link = (text(note, "object").to_owned(), text(note, "record").to_owned());
        if !link.1.is_empty() && !parents.contains_key(&link.1) && !wanted.contains(&link) {
            wanted.push(link);
        }
    }
    let ask = |(object, id): (String, String)| {
        let client = client.clone();
        async move { client.record(&object, &id).await.ok().map(|record| (id, json!({"title": value::title(&record, &object), "url": record["url"]}))) }
    };
    parents.extend(kit::side_by_side(wanted.into_iter().take(25).map(ask).collect(), 5).await.into_iter().flatten().flatten());
    screen["parents"] = Value::Object(parents);
    let mut rows = if start == 0 { vec![] } else { array(&screen["rows"]).to_vec() };
    let known: Vec<Value> = rows.iter().map(|one| one["id"].clone()).collect();
    rows.extend(new.into_iter().filter(|one| !known.contains(&one["id"])));
    rows.sort_by_key(|one| std::cmp::Reverse(kit::moment(text(one, "created")).map(|at| at.timestamp_millis())));
    screen["rows"] = json!(rows);
    screen["may"] = json!(client.may(api::CHANGE_NOTES));
    screen["members"] = json!(client.members().await?);
    Ok(())
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    match text(screen, "kind") {
        "lists" => {
            let client = Client::open(payload, api::LISTS).await?;
            screen["rows"] = json!(client.list("lists").await?);
        }
        "members" => {
            let client = Client::open(payload, api::MEMBERS).await?;
            screen["rows"] = json!(client.list("workspace_members").await?);
        }
        "notes" => {
            let client = Client::open(payload, api::NOTES).await?;
            if screen["panel"].is_null() {
                screen["panel"] = json!(kit::remembered(ctx, "attio-notes-panel").await.as_deref() != Some("off"));
            }
            notes(client, screen, 0).await?;
        }
        "note" => drop(Client::open(payload, api::CHANGE_NOTES).await?),
        "objects" => {
            let client = Client::open(payload, api::OBJECTS).await?;
            screen["rows"] = json!(client.list("objects").await?);
            screen["may"] = json!(client.may(api::NEW_OBJECT));
            screen["web"] = json!(client.page(""));
        }
        "object" => drop(Client::open(payload, api::NEW_OBJECT).await?),
        "attributes" => {
            let client = Client::open(payload, api::OBJECTS).await?;
            screen["rows"] = json!(client.attributes(text(screen, "slug")).await?);
            screen["web"] = json!(client.page(""));
        }
        _ => return Err(Fault::unknown()),
    }
    Ok(())
}

pub async fn more(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let start = screen["next"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(Fault::unknown)?;
    notes(Client::open(payload, api::NOTES).await?, screen, start).await
}

fn parent(list: &Value) -> String {
    let names: Vec<&str> = list["parent_object"].as_str().map_or_else(|| array(&list["parent_object"]).iter().filter_map(Value::as_str).collect(), |one| vec![one]);
    names.join(", ")
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "kind") {
        "members" => members(screen, view),
        "notes" => draw_notes(screen, view),
        "note" => {
            let note = &screen["note"];
            let actions = vec![view.submit("Save Changes", "save-note", Value::Null)];
            let content = kit::field("TextArea", "content", "Content", screen, json!(text(note, "content")), json!({"placeholder": "Markdown"}));
            Page::new("Edit Note", kit::form(vec![kit::input("title", "Title", screen, text(note, "title"), ""), content], actions))
        }
        "objects" => objects(screen, view),
        "object" => {
            let actions = vec![view.submit("Create Object", "save-object", Value::Null)];
            let fields = vec![
                kit::input("plural", "Plural Noun", screen, "", "For example Products"),
                kit::input("singular", "Singular Noun", screen, "", "For example Product"),
                kit::input("slug", "Identifier", screen, "", "For example product"),
                kit::describe("", "The identifier has small letters, digits and underscores. It cannot be changed later."),
            ];
            Page::new("New Custom Object", kit::form(fields, actions))
        }
        "attributes" => attributes(screen, view),
        _ => {
            let (found, more) = kit::matching(screen, |list| format!("{} {}", text(list, "name"), parent(list)));
            let row = |list: &Value| {
                let id = text(&list["id"], "list_id");
                let actions = vec![view.action("Open in Attio", "open-list", id), kit::copy(view, "Copy List ID", id, "List ID Copied"), kit::refresh(view)];
                Row { id, title: text(list, "name"), subtitle: &parent(list), icon: kit::glyph("📋"), actions, ..Row::default() }.build()
            };
            let rows: Vec<Value> = found.into_iter().map(row).collect();
            let again = [kit::refresh(view)];
            Page::new("Lists", kit::list(kit::rows_or(rows, "No Lists", "Lists of this workspace appear here.", &again), kit::searched("Search lists", screen, more)))
        }
    }
}

fn members(screen: &Value, view: &mut View) -> Page {
    let mut shared = export::actions(screen, view);
    shared.push(kit::refresh(view));
    let (found, more) = kit::matching(screen, |one| format!("{} {}", api::full_name(one), text(one, "email_address")));
    let row = |one: &Value| {
        let mail = text(one, "email_address");
        let mut actions = vec![kit::copy(view, "Copy Email", mail, "Email Copied"), kit::copy(view, "Copy Name", &api::full_name(one), "Name Copied")];
        actions.extend(shared.iter().cloned());
        let icon = one["avatar_url"].as_str().filter(|link| link.starts_with("https://")).map_or_else(|| kit::glyph("👤"), |link| json!({"source": link}));
        Row { id: text(&one["id"], "workspace_member_id"), title: &api::full_name(one), subtitle: mail, icon, accessories: vec![kit::tag(kit::line(text(one, "access_level")), "#8e8e93")], actions }.build()
    };
    let rows = found.into_iter().map(row).collect();
    Page::new("Members", kit::list(kit::rows_or(rows, "No Members", "Nobody matches.", &shared), kit::searched("Search by name or email", screen, more)))
}

fn draw_notes(screen: &Value, view: &mut View) -> Page {
    let mut shared = vec![view.action("Toggle Sidebar", "panel", Value::Null)];
    kit::key(view, "d");
    shared.push(kit::refresh(view));
    let (found, more) = kit::matching(screen, |one| format!("{} {}", text(one, "title"), text(one, "plain")));
    let panel = screen["panel"] == true && !found.is_empty();
    let room = kit::room(found.len());
    let row = |one: &Value| {
        let parent = &screen["parents"][text(one, "record")];
        let mut ids = vec![];
        if let Some(url) = parent["url"].as_str().filter(|url| !url.is_empty()) {
            ids.push(view.action("Open in Attio", "open", url));
        }
        if screen["may"] == true {
            ids.push(view.action("Edit Note", "push", json!({"kind": "note", "note": {"id": one["id"], "title": one["title"], "content": one["content"]}})));
            kit::key(view, "e");
        }
        ids.push(kit::copy(view, "Copy as Markdown", text(one, "content"), "Note Copied"));
        ids.push(kit::copy(view, "Copy as Plain Text", text(one, "plain"), "Note Copied"));
        ids.extend(shared.iter().cloned());
        let author = screen["members"][text(one, "author")].as_str().unwrap_or_default();
        let accessories = vec![kit::note(if panel { "" } else { author }), kit::note(kit::day(text(one, "created")))];
        let mut row = Row { id: text(one, "id"), title: &note_title(one), subtitle: text(parent, "title"), icon: kit::glyph("📝"), accessories, actions: ids }.build();
        if panel {
            let content = kit::plain(text(one, "content"), room);
            kit::aside(&mut row, if content.trim().is_empty() { "*Empty note*" } else { &content }, &[]);
        }
        row
    };
    let rows: Vec<Value> = found.into_iter().map(row).collect();
    if rows.is_empty() && !screen["next"].is_null() {
        shared.insert(0, view.action("Load More Notes", "more", Value::Null));
    }
    let mut props = kit::searched("Search notes", screen, more);
    props["isShowingDetail"] = json!(panel);
    Page::new("Notes", kit::list(kit::rows_or(rows, "No Notes", "None of the loaded notes matches.", &shared), props))
}

fn objects(screen: &Value, view: &mut View) -> Page {
    let mut shared = vec![];
    if screen["may"] == true {
        shared.push(view.action("New Custom Object", "push", json!({"kind": "object"})));
        kit::key(view, "n");
    }
    shared.push(kit::refresh(view));
    let (found, more) = kit::matching(screen, |one| format!("{} {}", text(one, "plural_noun"), text(one, "api_slug")));
    let row = |raw: &Value| {
        let one = records::object(raw);
        let (slug, plural) = (text(&one, "slug"), text(&one, "plural"));
        let standard = STANDARD.contains(&slug);
        let mut actions = vec![view.action("Records", "push", json!({"kind": "records", "server": true, "slug": slug}))];
        actions.push(view.action("Attributes", "push", json!({"kind": "attributes", "local": true, "slug": slug, "title": plural})));
        actions.push(view.action("Open in Attio", "open", format!("{}{}{}", text(screen, "web"), if standard { "" } else { "custom/" }, part(slug))));
        actions.extend(shared.iter().cloned());
        let accessories = vec![if standard { kit::tag("Standard", "#8e8e93") } else { kit::tag("Custom", "blue") }];
        Row { id: text(&raw["id"], "object_id"), title: plural, icon: if standard { records::icon(slug) } else { kit::glyph("📦") }, accessories, actions, ..Row::default() }.build()
    };
    let rows = found.into_iter().map(row).collect();
    Page::new("Objects", kit::list(kit::rows_or(rows, "No Objects", "None of the objects matches.", &shared), kit::searched("Search objects", screen, more)))
}

fn attributes(screen: &Value, view: &mut View) -> Page {
    let slug = text(screen, "slug");
    let (found, more) = kit::matching(screen, |one| format!("{} {} {}", text(one, "title"), text(one, "slug"), text(one, "type")));
    let row = |one: &Value| {
        let own = text(one, "slug");
        let actions = vec![
            kit::copy(view, "Copy API Slug", own, "API Slug Copied"),
            kit::copy(view, "Copy Attribute ID", text(one, "id"), "Attribute ID Copied"),
            view.action("Open in Attio", "open", format!("{}{}/{}", text(screen, "web"), part(slug), part(own))),
            kit::refresh(view),
        ];
        let accessories = vec![kit::tag(if one["required"] == true { "Required" } else { "" }, "orange"), if one["writable"] == true { kit::tag("Writable", "green") } else { kit::tag("Read-only", "#8e8e93") }];
        Row { id: own, title: text(one, "title"), subtitle: text(one, "type"), icon: kit::glyph(kind_icon(text(one, "type"))), accessories, actions }.build()
    };
    let rows: Vec<Value> = found.into_iter().map(row).collect();
    let again = [kit::refresh(view)];
    let title = format!("Attributes of {}", text(screen, "title"));
    Page::new(title, kit::list(kit::rows_or(rows, "No Attributes", "None of the attributes matches.", &again), kit::searched("Search attributes", screen, more)))
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "text" => "🔤",
        "domain" => "🌐",
        "location" => "📍",
        "currency" => "💵",
        "date" => "📅",
        "timestamp" => "🕒",
        "checkbox" => "☑️",
        "number" => "🔢",
        "rating" => "⭐",
        "select" => "📋",
        "status" => "🔄",
        "email-address" => "✉️",
        "phone-number" => "📞",
        "personal-name" | "actor-reference" => "👤",
        "record-reference" => "🔗",
        "interaction" => "💬",
        _ => "❔",
    }
}

async fn save_note(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let note = &screen["note"];
    let form = &payload["formValues"];
    let mut changes = Map::new();
    if text(form, "title") != text(note, "title") {
        changes.insert("title".into(), json!(text(form, "title")));
    }
    if text(form, "content") != text(note, "content") {
        changes.insert("format".into(), json!("markdown"));
        changes.insert("content".into(), json!(text(form, "content")));
    }
    let title = kit::line(text(form, "title"));
    if changes.is_empty() {
        return Ok(After::Done("Nothing Changed".into(), title));
    }
    let client = Client::open(payload, api::CHANGE_NOTES).await?;
    client.send("PATCH", &format!("notes/{}", part(text(note, "id"))), Some(json!({"data": changes}))).await?;
    Ok(After::Done("Note Saved".into(), title))
}

async fn save_object(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let fields: HashMap<&str, &str> = ["plural", "singular", "slug"].map(|name| (name, kit::entry(payload, name))).into();
    let of = |name: &str| fields.get(name).copied().unwrap_or_default();
    let mut errors = Errors::new();
    for (name, title) in [("plural", "The plural noun"), ("singular", "The singular noun"), ("slug", "The identifier")] {
        if of(name).is_empty() {
            errors.push((name.into(), format!("{title} is required")));
        }
    }
    if !of("slug").bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        errors.push(("slug".into(), "Use only small letters, digits and underscores".into()));
    }
    kit::check(screen, errors)?;
    let client = Client::open(payload, api::NEW_OBJECT).await?;
    let body = json!({"data": {"api_slug": of("slug"), "singular_noun": of("singular"), "plural_noun": of("plural")}});
    client.send("POST", "objects", Some(body)).await?;
    Ok(After::Done("Object Created".into(), of("plural").to_owned()))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "save-note" => save_note(payload, screen).await,
        "save-object" => save_object(payload, screen).await,
        "panel" => {
            let on = screen["panel"] != true;
            kit::remember(ctx, "attio-notes-panel", json!(if on { "on" } else { "off" })).await?;
            screen["panel"] = json!(on);
            Ok(After::Redraw)
        }
        "export" => {
            let row = |one: &Value| vec![api::full_name(one), text(one, "email_address").to_owned(), text(one, "access_level").to_owned()];
            let rows = array(&screen["rows"]).iter().map(row).collect();
            export::save(screen, "members", data.as_str().unwrap_or_default(), ["Name", "Email", "Access"].map(str::to_owned).to_vec(), rows).await
        }
        "open-list" => {
            let client = Client::open(payload, api::LISTS).await?;
            let list = part(data.as_str().unwrap_or_default());
            let views = client.list(&format!("lists/{list}/views")).await?;
            let view = views.iter().map(|one| text(&one["id"], "view_id")).find(|id| !id.is_empty()).ok_or_else(|| Fault::titled("Cannot Be Opened", "This list has no views."))?;
            ui::open_url(ctx, &client.page(&format!("collection/{list}/view/{}", part(view)))).await?;
            Ok(After::Stay)
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_have_a_title_of_some_kind() {
        assert_eq!(note_title(&json!({"title": " Встреча ", "plain": "x"})), "Встреча");
        assert_eq!(note_title(&json!({"title": "", "plain": "\n\n first \nsecond"})), "first");
        assert_eq!(note_title(&json!({"plain": "ж".repeat(70)})), format!("{}…", "ж".repeat(60)));
        assert_eq!(note_title(&json!({})), "Untitled note");
    }

    #[test]
    fn lists_belong_to_one_or_more_objects() {
        assert_eq!(parent(&json!({"parent_object": ["people", "deals"]})), "people, deals");
        assert_eq!(parent(&json!({"parent_object": "people"})), "people");
    }
}
