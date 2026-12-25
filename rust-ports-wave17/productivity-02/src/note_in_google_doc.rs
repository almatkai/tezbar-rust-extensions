//! Notes in Google Docs: puts a note with its time at the end of a document. The sign-in reaches
//! only the documents that were made here.
use crate::{
    google::{self, App, Fail, Gate},
    kit::{self, Panel},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const APP: App = App {
    title: "Notes in Google Docs",
    preference: "googleClientId",
    scope: "https://www.googleapis.com/auth/drive.file",
    api: "Google Docs API and the Google Drive API",
    purpose: "Tezbar adds your notes to documents it creates in your Google Drive. It cannot see your other files.",
};
const STORE: &str = "notes";
const FILES: &str = "https://www.googleapis.com/drive/v3/files";
const DOCUMENTS: &str = "https://docs.googleapis.com/v1/documents";
/// Made with the first note when there is no document yet.
const FIRST_NAME: &str = "Tezbar Notes";
const MAX_NOTE: usize = 100_000;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(op, "extension:search-text-changed" | "extension:load-more") {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = match google::gate(ctx, &APP, op, payload, state).await {
        Gate::Reply(reply) => return reply,
        Gate::Open => ("refresh".to_owned(), Value::Null),
        Gate::Pass if op == "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        // A form that is being filled in stays.
        Gate::Pass => return Ok(sdk::unchanged()),
    };
    if kit::field(payload, &note_id(state)).len() > MAX_NOTE {
        return Err("This note is too long. Send it in parts.".into());
    }
    if let Some(note) = payload["formValues"][note_id(state)].as_str() {
        state["note"] = json!(note);
    }
    match act(ctx, &verb, data.as_str().unwrap_or_default(), payload, state).await {
        Ok(reply) => Ok(reply),
        Err(Fail::SignIn) => Ok(google::expired(&APP, state)),
        Err(Fail::Other(failure)) if verb == "refresh" => {
            Ok(kit::trouble(state, APP.title, "Your documents could not be loaded", &failure.text))
        }
        Err(Fail::Other(failure)) => Err(failure.text),
    }
}

/// Each note has a new field, because the app keeps typed text by the name of the field.
fn note_id(state: &Value) -> String {
    format!("noteContent{}", kit::size(&state["sent"], 0))
}

async fn act(ctx: &ExtensionContext, verb: &str, id: &str, payload: &Value, state: &mut Value) -> Result<Value, Fail> {
    match verb {
        "refresh" => {
            load(ctx, payload, state).await?;
            if state["screen"] == "documents" {
                return Ok(documents(state));
            }
        }
        "settings" => return Ok(kit::settings(ctx).await?),
        "open" => return Ok(ui::open_url(ctx, &format!("https://docs.google.com/document/d/{id}/edit")).await?),
        "target" => state["target"] = json!(id),
        "documents" => return Ok(documents(state)),
        "default" => {
            set_default(ctx, state, id).await?;
            return Ok(kit::with_notice(documents(state), "New notes go to this document", true));
        }
        "create" => return Ok(create_form(state)),
        "create-send" => {
            let name = ui::clean_line(kit::field(payload, "fileName"), 200);
            if name.is_empty() {
                return Err("Type a name for the document".to_owned().into());
            }
            create(ctx, payload, state, &name).await?;
            return Ok(kit::with_notice(documents(state), "Document created", true));
        }
        "send" => {
            let name = send(ctx, payload, state).await?;
            return Ok(kit::with_notice(form(state), &format!("Added to {name}"), true));
        }
        _ => {}
    }
    Ok(form(state))
}

async fn load(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), Fail> {
    let answer = google::send(ctx, &APP, payload, || {
        let mut url = String::from(FILES);
        let query = [
            ("q", "trashed = false and mimeType = 'application/vnd.google-apps.document'"),
            ("fields", "files(id,name,modifiedTime)"),
            ("orderBy", "recency desc"),
            ("pageSize", "20"),
        ];
        for (index, (name, value)) in query.iter().enumerate() {
            let sign = if index == 0 { '?' } else { '&' };
            url.push_str(&format!("{sign}{name}={}", sdk::encode_component(value)));
        }
        Request::get(url)
    })
    .await?;
    let files = kit::list(&answer["files"]).iter().filter(|file| valid(ui::text(file, "id")));
    let files: Vec<Value> = files.map(|file| json!({"id": file["id"], "name": ui::clean_line(ui::text(file, "name"), 300), "time": file["modifiedTime"]})).collect();
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved settings of this extension are damaged".to_owned())?;
    let known = |id: &Value| files.iter().any(|file| file["id"] == *id);
    let first = files.first().map(|file| file["id"].clone()).unwrap_or_default();
    state["default"] = if known(&store["default"]) { store["default"].clone() } else { first };
    if !known(&state["target"]) {
        state["target"] = state["default"].clone();
    }
    state["files"] = json!(files);
    Ok(())
}

/// Ids go into addresses.
fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn file<'a>(state: &'a Value, id: &Value) -> Option<&'a Value> {
    kit::list(&state["files"]).iter().find(|file| file["id"] == *id)
}

async fn set_default(ctx: &ExtensionContext, state: &mut Value, id: &str) -> Result<(), String> {
    let own = id.to_owned();
    let saved = sdk::update_store(ctx, STORE, move |store| {
        store["default"] = json!(own);
        Ok(())
    });
    saved.await.map_err(|_| "The choice could not be saved")?;
    state["default"] = json!(id);
    state["target"] = json!(id);
    Ok(())
}

/// Creates a document and puts it at the top of the list. The first one becomes the default.
async fn create(ctx: &ExtensionContext, payload: &Value, state: &mut Value, name: &str) -> Result<String, Fail> {
    let answer = google::send(ctx, &APP, payload, || Request::post(DOCUMENTS, json!({"title": name})).timeout(30)).await?;
    let id = ui::text(&answer, "documentId").to_owned();
    if !valid(&id) {
        return Err("Google did not say where the document is. Look for it in Google Drive.".to_owned().into());
    }
    let first = kit::list(&state["files"]).is_empty();
    if !state["files"].is_array() {
        state["files"] = json!([]);
    }
    if let Some(files) = state["files"].as_array_mut() {
        files.insert(0, json!({"id": id, "name": name, "time": chrono::Utc::now().to_rfc3339()}));
    }
    if first {
        set_default(ctx, state, &id).await?;
    }
    Ok(id)
}

/// Adds the note. Returns the name of its document.
async fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<String, Fail> {
    let note = ui::text(state, "note").trim().to_owned();
    if note.is_empty() {
        return Err("Write a note first".to_owned().into());
    }
    let id = match file(state, &state["target"]) {
        Some(file) => ui::text(file, "id").to_owned(),
        None => create(ctx, payload, state, FIRST_NAME).await?,
    };
    // Google also writes into documents in the trash, where nobody would look for the note.
    let found = google::send(ctx, &APP, payload, || Request::get(format!("{FILES}/{id}?fields=id,trashed"))).await;
    let gone = || "This document no longer exists in your Google Drive. Refresh the list and choose another one.".to_owned();
    match found {
        Ok(file) if file["trashed"] == true => return Err(gone().into()),
        Err(Fail::Other(failure)) if failure.status == 404 => return Err(gone().into()),
        Err(other) => return Err(other),
        Ok(_) => {}
    }
    let text = format!("\n{}\n{note}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    let change = json!({"requests": [{"insertText": {"endOfSegmentLocation": {"segmentId": ""}, "text": text}}]});
    let sent = google::send(ctx, &APP, payload, || Request::post(format!("{DOCUMENTS}/{id}:batchUpdate"), change.clone()).timeout(30)).await;
    if let Err(Fail::Other(mut failure)) = sent {
        if failure.status == 0 {
            // The answer got lost, not necessarily the note.
            failure.text.push_str(" The note may have arrived. Look into the document before you send it again.");
        }
        return Err(failure.into());
    }
    sent?;
    state["sent"] = json!(kit::size(&state["sent"], 0) + 1);
    state["note"] = json!("");
    Ok(file(state, &json!(id)).map(|file| ui::text(file, "name").to_owned()).unwrap_or_default())
}

// ---- Screens

fn form(state: &mut Value) -> Value {
    state["screen"] = json!("note");
    let mut view = View::default();
    let files = kit::list(&state["files"]).to_vec();
    let mut actions = vec![view.send("Send Note", "send"), view.send("All Documents", "documents")];
    for file in files.iter().filter(|file| file["id"] != state["target"]) {
        let title = format!("Send to {}", kit::clip(ui::text(file, "name"), 60));
        actions.push(view.send_with(&title, "target", ui::text(file, "id")));
    }
    if state["target"].is_string() {
        actions.push(view.act("Open the Document in the Browser", "open", state["target"].clone()));
    }
    actions.push(view.act("Sign Out", "google-out", Value::Null));
    let name = |id: &Value| file(state, id).map(|file| ui::text(file, "name").to_owned());
    let mut about = match name(&state["target"]) {
        Some(name) => format!("This note goes to: {name}"),
        None => format!("This note goes to a new document: {FIRST_NAME}"),
    };
    if let Some(name) = name(&state["default"]).filter(|_| state["default"] != state["target"]) {
        about.push_str(&format!("\nThe default document is: {name}"));
    }
    let note = json!({"id": note_id(state), "title": "Note", "placeholder": "What do you want to remember?", "defaultValue": ui::text(state, "note")});
    let fields = vec![ui::node("Form.TextArea", note, vec![]), ui::node("Form.Description", json!({"text": about}), vec![])];
    kit::show(view, state, APP.title, ui::node("Form", json!({"navigationTitle": "Quick Note", "actionIds": actions}), fields))
}

fn documents(state: &mut Value) -> Value {
    state["screen"] = json!("documents");
    let mut view = View::default();
    let back = view.hook("note", Value::Null);
    let rows: Vec<Value> = kit::list(&state["files"])
        .iter()
        .map(|file| {
            let id = ui::text(file, "id");
            let actions = vec![
                view.act("Set as Default", "default", id),
                view.act("Open in Browser", "open", id),
                view.act("Create New Document", "create", Value::Null),
                view.act("Refresh", "refresh", Value::Null),
            ];
            let mut row = ui::list_item(id, ui::text(file, "name"), "", None, actions);
            let time = chrono::DateTime::parse_from_rfc3339(ui::text(file, "time")).ok();
            let time = time.map(|time| time.with_timezone(&chrono::Local).format("Changed %Y-%m-%d %H:%M").to_string()).unwrap_or_default();
            kit::accessories(&mut row, &[if file["id"] == state["default"] { "Default" } else { "" }, &time]);
            row
        })
        .collect();
    let children = if rows.is_empty() {
        let actions = [view.act("Create New Document", "create", Value::Null), view.act("Refresh", "refresh", Value::Null)];
        vec![ui::empty("List.EmptyView", "No documents yet", "Only documents that were created here are shown.", &actions)]
    } else {
        rows
    };
    let props = json!({"navigationTitle": "All Documents", "searchBarPlaceholder": "Search documents", "backActionId": back});
    kit::show(view, state, APP.title, ui::node("List", props, children))
}

fn create_form(state: &mut Value) -> Value {
    state["screen"] = json!("create");
    let mut view = View::default();
    let (create, back) = (view.send("Create Document", "create-send"), view.hook("documents", Value::Null));
    let field = json!({"id": "fileName", "title": "Name", "placeholder": "Name of the document", "required": true});
    let props = json!({"navigationTitle": "New Document", "actionIds": [create], "backActionId": back});
    kit::show(view, state, APP.title, ui::node("Form", props, vec![ui::node("Form.TextField", field, vec![])]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_fit_into_an_address() {
        assert!(valid("1aB_-z"));
        for bad in ["", "a/b", "a?b", "..", "é", &"a".repeat(201)] {
            assert!(!valid(bad), "{bad}");
        }
    }
}
