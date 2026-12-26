//! The forms for contacts, deals, organizations and photos.
//!
//! A person or an organization is chosen in a list of its own, because a form of the app cannot
//! search a service. The actions that leave the form for it carry everything that was typed.
use super::{kind, number, picture_type, Client};
use crate::kit::{self, array, text, After, Errors, Fault, Page, View};
use serde_json::{json, Map, Value};
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::{Body, Request};

const PHOTO_LIMIT: u64 = 10 * 1024 * 1024;
/// The addresses and numbers of a contact: field in the API, id in the form, name, labels.
type List = (&'static str, &'static str, &'static str, &'static [(&'static str, &'static str)]);
const LISTS: [List; 2] = [
    ("emails", "email", "Email", &[("work", "Work"), ("home", "Home"), ("other", "Other")]),
    ("phones", "phone", "Phone", &[("work", "Work"), ("mobile", "Mobile"), ("home", "Home"), ("other", "Other")]),
];

/// What a form is for: the record in the API, its name, and the title of its first field.
fn subject(screen: &Value) -> (&'static str, &'static str, &'static str) {
    match text(screen, "kind") {
        "contact" => ("person", "Contact", "Name"),
        "deal" => ("deal", "Deal", "Title"),
        _ => ("organization", "Organization", "Organization Name"),
    }
}

/// Fills the form: with the record to change, or with what the caller knows already. Loading again
/// keeps what was chosen.
pub async fn load(client: &Client, screen: &mut Value) -> Result<(), Fault> {
    // A form that was emptied after saving starts anew.
    let round = json!(screen["round"].as_u64().unwrap_or(0));
    if screen["ready"] == round || screen["kind"] == "photo" {
        return Ok(());
    }
    let (what, ..) = subject(screen);
    let id = text(screen, "id").to_owned();
    if id.is_empty() {
        for link in ["person", "organization"] {
            screen[link] = screen["start"][link].clone();
        }
    } else {
        let record = client.record(what, &id).await?;
        for (link, field, path) in [("person", "person_id", "v2/persons"), ("organization", "org_id", "v2/organizations")] {
            let known = kit::id(&record[field]);
            if !known.is_empty() {
                let name = Some(client.name(path, &record[field]).await).filter(|name| !name.is_empty()).unwrap_or_else(|| format!("No. {known}"));
                screen[link] = json!({"id": known, "name": name});
            }
        }
        screen["record"] = record;
    }
    for (list, id, ..) in LISTS {
        screen[id] = json!(array(&screen["record"][list]).len().max(1));
    }
    screen["ready"] = round;
    Ok(())
}

fn link_name(screen: &Value, link: &str) -> String {
    let name = kit::line(text(&screen[link], "name"));
    if screen[link].is_object() && !name.is_empty() { name } else { format!("No {link}") }
}

/// The actions to choose a linked record.
fn links(view: &mut View, screen: &Value, links: &[&str], actions: &mut Vec<String>) {
    for link in links {
        let title = if *link == "person" { "Person" } else { "Organization" };
        actions.push(view.submit(&format!("Choose {title}…"), "pick", json!({"what": link})));
        kit::key(view, if *link == "person" { "p" } else { "o" });
        if screen[*link].is_object() {
            actions.push(view.submit(&format!("Remove {title}"), "unlink", json!({"what": link})));
        }
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    if screen["kind"] == "photo" {
        let actions = vec![view.submit("Upload", "photo", Value::Null)];
        let hint = "A square PNG, JPG or GIF with at least 128 pixels on each side. It replaces the photo that the contact has now.";
        let picker = kit::field("FilePicker", "file", "Image", screen, json!([]), json!({"canChooseFiles": true, "canChooseDirectories": false, "allowMultipleSelection": false}));
        return Page::new("Upload Photo", kit::form(vec![kit::describe("Contact", text(screen, "name")), picker, kit::describe("Image", hint)], actions));
    }
    let (what, noun, first) = subject(screen);
    let record = &screen["record"];
    let changes = !text(screen, "id").is_empty();
    let submit = match (changes, what) {
        (true, _) => format!("Update {noun}"),
        (_, "deal") => "Create Deal".into(),
        _ => format!("Add {noun}"),
    };
    let mut actions = vec![view.submit(&submit, "save", Value::Null)];
    let known = if changes { record["name"].as_str().or(record["title"].as_str()).unwrap_or_default() } else { text(&screen["start"], "name") };
    let mut fields = vec![kit::input("name", first, screen, known, &format!("Required, the {} of the {}", if what == "deal" { "title" } else { "name" }, noun.to_lowercase()))];
    match what {
        "person" => {
            fields.push(kit::describe("Organization", &link_name(screen, "organization")));
            links(view, screen, &["organization"], &mut actions);
            fields.push(kit::input("job", "Job Title", screen, text(record, "job_title"), "Optional, needs contact sync in Pipedrive"));
            for (list, id, title, labels) in LISTS {
                let rows = screen[id].as_u64().unwrap_or(1).min(50);
                for at in 0..rows {
                    let entry = &record[list][usize::try_from(at).unwrap_or(0)];
                    let name = if at == 0 { title.to_owned() } else { format!("{title} {}", at + 1) };
                    let label = Some(text(entry, "label")).filter(|label| !label.is_empty()).unwrap_or("work");
                    let mut options = kit::options(labels);
                    if !options.iter().any(|(value, _)| value == label) {
                        options.push((label.into(), kit::line(label)));
                    }
                    fields.push(kit::input(&format!("{id}-{at}"), &name, screen, text(entry, "value"), if id == "email" { "name@example.com" } else { "+1 555 0100" }));
                    fields.push(kit::field("Dropdown", &format!("{id}-type-{at}"), &format!("{name} Type"), screen, json!(label), json!({"options": options})));
                }
                actions.push(view.submit(&format!("Add Another {title}"), "another", json!({"list": id})));
            }
        }
        "deal" => {
            let value = record["value"].as_f64().map(|value| value.to_string()).unwrap_or_default();
            let currency = text(record, "currency");
            let title = if currency.is_empty() { "Value".to_owned() } else { format!("Value ({})", kit::line(currency)) };
            fields.push(kit::input("value", &title, screen, &value, if changes { "Left empty, the value stays as it is" } else { "Optional, for example 100,000" }));
            fields.push(kit::describe("Person", &link_name(screen, "person")));
            fields.push(kit::describe("Organization", &link_name(screen, "organization")));
            links(view, screen, &["person", "organization"], &mut actions);
        }
        _ => fields.push(kit::field("TextArea", "note", "Note", screen, json!(""), json!({"placeholder": if changes { "Optional, is added as a new note" } else { "Optional" }}))),
    }
    if let Some(name) = screen["last"]["name"].as_str() {
        fields.insert(0, kit::describe("Added", name));
        actions.push(view.action("Open the Last One in Browser", "open", text(&screen["last"], "url")));
    }
    Page::new(submit, kit::form(fields, actions))
}

/// The entries of the form for `list`, in the shape of the API. What the form does not show of an
/// entry, such as which one is the main address, stays.
fn entries(screen: &Value, payload: &Value, list: &str, id: &str) -> Vec<Value> {
    let rows = usize::try_from(screen[id].as_u64().unwrap_or(1)).unwrap_or(1).min(50);
    let mut entries: Vec<Value> = (0..rows)
        .filter_map(|at| {
            let value = kit::entry(payload, &format!("{id}-{at}"));
            let label = Some(kit::entry(payload, &format!("{id}-type-{at}"))).filter(|label| !label.is_empty()).unwrap_or("work");
            let main = screen["record"][list][at]["primary"] == true;
            (!value.is_empty()).then(|| json!({"value": value, "label": label, "primary": main}))
        })
        .collect();
    if !entries.iter().any(|entry| entry["primary"] == true) {
        if let Some(first) = entries.first_mut() {
            first["primary"] = json!(true);
        }
    }
    entries
}

/// The fields to send: all that are filled in for a new record, only the changed ones otherwise.
fn collect(screen: &Value, payload: &Value) -> Result<Map<String, Value>, Errors> {
    let (what, noun, _) = subject(screen);
    let record = &screen["record"];
    let changes = record.is_object();
    let mut fields = Map::new();
    let mut errors = Errors::new();
    let name = kit::entry(payload, "name");
    let title = if what == "deal" { "title" } else { "name" };
    if name.is_empty() {
        errors.push(("name".into(), format!("{noun} {title} is required")));
    }
    if !changes || name != text(record, title).trim() {
        fields.insert(title.into(), json!(name));
    }
    for (link, field, wanted) in [("person", "person_id", what == "deal"), ("organization", "org_id", what != "organization")] {
        let id = screen[link]["id"].as_str().and_then(|id| id.parse::<u64>().ok());
        if wanted && id != record[field].as_u64() {
            fields.insert(field.into(), json!(id));
        }
    }
    if what == "person" {
        let job = kit::entry(payload, "job");
        if job != text(record, "job_title").trim() {
            fields.insert("job_title".into(), json!(job));
        }
        for (list, id, ..) in LISTS {
            let now = entries(screen, payload, list, id);
            let short = |entry: &Value| (text(entry, "value").trim().to_owned(), Some(text(entry, "label")).filter(|l| !l.is_empty()).unwrap_or("work").to_owned());
            if !array(&record[list]).iter().filter(|old| !text(old, "value").trim().is_empty()).map(short).eq(now.iter().map(short)) {
                fields.insert(list.into(), json!(now));
            }
        }
    }
    let typed = kit::entry(payload, "value");
    if what == "deal" && !typed.is_empty() {
        match kit::number(typed) {
            Some(value) if record["value"].as_f64() == Some(value) => {}
            Some(value) => drop(fields.insert("value".into(), json!(value))),
            None => errors.push(("value".into(), "Enter a number, for example 1500 or 1,500.50".into())),
        }
    }
    if errors.is_empty() { Ok(fields) } else { Err(errors) }
}

/// Notes are HTML.
fn note(content: &str) -> String {
    let safe = content.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    safe.lines().collect::<Vec<_>>().join("<br>")
}

async fn save(ctx: &ExtensionContext, client: &Client, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (what, noun, _) = subject(screen);
    let id = text(screen, "id").to_owned();
    let fields = match collect(screen, payload) {
        Ok(fields) => fields,
        Err(errors) => return kit::check(screen, errors).map(|()| After::Stay),
    };
    let name = kit::line(kit::entry(payload, "name"));
    if id.is_empty() {
        let similar = client.search(&name, what, 10).await?;
        if !similar.is_empty() {
            let sample: Vec<&str> = similar.iter().take(3).map(|one| text(one, "name")).collect();
            let message = format!("Pipedrive already has {} with a similar name:\n\n{}\n\nCreate “{name}” anyway?", kit::count(similar.len(), &noun.to_lowercase()), sample.join("\n"));
            if !kit::confirm(ctx, &format!("Possible Duplicate {noun}"), &message, "Create Anyway").await? {
                return Ok(After::Redraw);
            }
        }
    }
    let content = kit::entry(payload, "note");
    let had_job = fields.contains_key("job_title");
    if fields.is_empty() && content.is_empty() {
        return Ok(After::Done("Nothing Changed".into(), name));
    }
    let saved = if fields.is_empty() {
        Value::Null
    } else {
        client.save(what, &id, Value::Object(fields)).await.map_err(|fault| {
            let hint = if had_job && fault.title == "No Access" { " Pipedrive accepts a job title only after contact sync was set up." } else { "" };
            Fault { message: fault.message + hint, ..fault }
        })?
    };
    let new = if id.is_empty() { kit::id(&saved["id"]) } else { id.clone() };
    if !new.is_empty() {
        screen["last"] = json!({"name": name, "url": client.web(&format!("{what}/{new}"))});
    }
    let done = format!("{noun} {}", if id.is_empty() { "Created" } else { "Updated" });
    if what == "organization" && !content.is_empty() {
        let body = json!({"content": note(content), "org_id": number(&new)?});
        if let Err(fault) = client.send(Request::post(client.api("v1/notes"), body)).await {
            return Ok(After::DonePartly(format!("{done} Without the Note"), fault.message));
        }
    }
    match screen["gives"].as_str() {
        // The list from which the record was missing is left as well.
        Some(link) if !new.is_empty() => Ok(After::Give(2, json!({link: {"id": new, "name": name}}), Some((done, name)))),
        _ => Ok(After::Done(done, name)),
    }
}

async fn photo(client: &Client, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let wrong = |screen: &mut Value, error: &str| kit::check(screen, vec![("file".into(), error.into())]).map(|()| After::Stay);
    let Some(path) = kit::entries(payload, "file").into_iter().next() else { return wrong(screen, "Choose an image") };
    let path = Path::new(&path);
    let bytes = match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() && meta.len() <= PHOTO_LIMIT => tokio::fs::read(path).await.ok(),
        Ok(meta) if meta.is_file() => return wrong(screen, "Choose an image of at most 10 MB"),
        _ => None,
    };
    let Some(bytes) = bytes else { return wrong(screen, "This file cannot be read") };
    let Some(mime) = picture_type(&bytes) else { return wrong(screen, "Choose a PNG, JPG or GIF image") };
    let ending = mime.trim_start_matches("image/");
    let part = reqwest::multipart::Part::bytes(bytes).file_name(format!("photo.{ending}")).mime_str(mime).map_err(|_| Fault::unknown())?;
    let url = client.api(&format!("v1/persons/{}/picture", number(text(screen, "id"))?));
    let request = Request::new(reqwest::Method::POST, url).body(Body::Multipart(reqwest::multipart::Form::new().part("file", part))).timeout(60);
    client.send(request).await?;
    Ok(After::Done("Photo Uploaded".into(), text(screen, "name").to_owned()))
}

pub async fn act(ctx: &ExtensionContext, client: &Client, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let link = text(&data, "what");
    match verb {
        "save" => save(ctx, client, payload, screen).await,
        "photo" => photo(client, payload, screen).await,
        "pick" => {
            kind(link)?;
            // A contact made from here belongs to the organization that is chosen already.
            Ok(After::Push(json!({"kind": "choose", "what": link, "organization": screen["organization"], "server": true})))
        }
        "unlink" => {
            screen[link] = Value::Null;
            Ok(After::Redraw)
        }
        "another" => {
            let id = text(&data, "list");
            let rows = screen[id].as_u64().unwrap_or(1);
            if !kit::entry(payload, &format!("{id}-{}", rows.saturating_sub(1))).is_empty() {
                screen[id] = json!(rows.saturating_add(1).min(50));
            }
            Ok(After::Redraw)
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> Value {
        json!({"kind": "contact", "id": "5", "organization": {"id": "9", "name": "X"}, "email": 2, "phone": 1, "record": {
            "id": 5, "name": "Анна", "org_id": 9, "job_title": "Boss",
            "emails": [{"value": "a@x.test", "label": "billing", "primary": false}, {"value": "b@x.test", "label": "home", "primary": true}], "phones": [],
        }})
    }

    fn typed(changes: Value) -> Value {
        let mut values = json!({"name": "Анна", "job": "Boss", "email-0": "a@x.test", "email-type-0": "billing", "email-1": "b@x.test", "email-type-1": "home", "phone-0": "", "phone-type-0": "work"});
        for (name, value) in changes.as_object().unwrap() {
            values[name.as_str()] = value.clone();
        }
        json!({"formValues": values})
    }

    #[test]
    fn only_changes_are_sent() {
        assert_eq!(collect(&person(), &typed(json!({}))).unwrap(), Map::new());
        let sent = collect(&person(), &typed(json!({"email-0": "c@x.test"}))).unwrap();
        assert_eq!(Value::Object(sent), json!({"emails": [{"value": "c@x.test", "label": "billing", "primary": false}, {"value": "b@x.test", "label": "home", "primary": true}]}));
        let sent = collect(&person(), &typed(json!({"email-1": "", "phone-0": "+7 700"}))).unwrap();
        assert_eq!(Value::Object(sent), json!({"emails": [{"value": "a@x.test", "label": "billing", "primary": true}], "phones": [{"value": "+7 700", "label": "work", "primary": true}]}));
        let mut screen = person();
        screen["organization"] = Value::Null;
        assert_eq!(Value::Object(collect(&screen, &typed(json!({}))).unwrap()), json!({"org_id": null}));
        assert!(collect(&person(), &typed(json!({"name": " "}))).is_err());
    }

    #[test]
    fn new_deals_need_a_title_and_a_real_number() {
        let screen = json!({"kind": "deal", "person": {"id": "3", "name": "A"}});
        let deal = |value: &str| collect(&screen, &json!({"formValues": {"name": "Сделка", "value": value}}));
        assert_eq!(Value::Object(deal("100,000").unwrap()), json!({"title": "Сделка", "value": 100000.0, "person_id": 3}));
        assert_eq!(Value::Object(deal("").unwrap()), json!({"title": "Сделка", "person_id": 3}));
        assert_eq!(deal("12k").unwrap_err()[0].0, "value");
    }

    #[test]
    fn notes_are_text() {
        assert_eq!(note("a <b>\nc & d"), "a &lt;b&gt;<br>c &amp; d");
    }
}
