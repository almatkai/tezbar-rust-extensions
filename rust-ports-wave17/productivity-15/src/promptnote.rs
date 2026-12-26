//! PromptNote: prompts as notes with versions, tags and favorites in the user's PromptNote account.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use account::{ended, new_id, Account, ENDED};
use chrono::{Local, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod account;
mod pin;

const WEB: &str = "https://app.promptnoteapp.com";
const FEEDBACK: &str = "https://iohpo.featurebase.app/?b=695f9152f13092ad189fb4de";
/// What is not in the trash.
const THERE: &str = "or=(deleted.is.null,deleted.eq.false)";
/// A tag deeper than this is cut in the tree. PromptNote itself makes trees of a few levels.
const DEEP: usize = 12;

struct Notes;

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn is(id: &str) -> String {
    format!("eq.{}", crate::net::part(id))
}

fn tags(row: &Value) -> Vec<String> {
    array(&row["tags"]).iter().filter_map(Value::as_str).filter(|tag| !tag.is_empty()).map(str::to_owned).collect()
}

/// The part of a note that the lists need.
fn brief(note: &Value, versions: usize) -> Value {
    json!({
        "id": text(note, "id"), "title": kit::line(text(note, "title")), "tags": tags(note), "versions": versions,
        "updated": text(note, "updated_at"), "archived": text(note, "archived_at"), "hidden": note["archived"] == true,
        "pinned": note["pinned"] == true, "pinned_at": text(note, "pinned_at"), "protected": note["is_protected"] == true,
    })
}

/// Every note that is not in the trash, the last changed first.
async fn notes(account: &Account) -> Result<Vec<Value>, Fault> {
    let query = format!("select=*&{THERE}&order=updated_at.desc,id.asc");
    let (notes, versions) = tokio::try_join!(account.read("notes", &query), counts(account))?;
    Ok(notes.iter().map(|note| brief(note, versions.get(text(note, "id")).copied().unwrap_or(0))).collect())
}

async fn counts(account: &Account) -> Result<HashMap<String, usize>, Fault> {
    let mut found: HashMap<String, usize> = HashMap::new();
    for row in account.read("snippets", &format!("select=note_id&{THERE}&order=id.asc")).await? {
        let count = found.entry(text(&row, "note_id").to_owned()).or_default();
        *count = count.saturating_add(1);
    }
    Ok(found)
}

async fn favorites(account: &Account) -> Result<BTreeSet<String>, Fault> {
    let rows = account.read("snippets", &format!("select=note_id&favorite=eq.true&{THERE}&order=id.asc")).await?;
    Ok(rows.iter().map(|row| text(row, "note_id").to_owned()).collect())
}

fn all_tags(notes: &[Value]) -> Vec<String> {
    notes.iter().flat_map(tags).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The tags as a tree in reading order. `ai/work` also makes a row for `ai`. The number counts the
/// notes that View Notes would show: those with exactly this tag that are not archived.
fn tree(notes: &[Value]) -> Vec<Value> {
    let mut paths: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for note in notes {
        for tag in tags(note) {
            let parts: Vec<String> = tag.split('/').map(str::to_owned).collect();
            for depth in 1..=parts.len().min(DEEP) {
                let count = paths.entry(parts.iter().take(depth).cloned().collect()).or_default();
                *count = count.saturating_add(usize::from(depth == parts.len() && note["hidden"] != true));
            }
        }
    }
    let parents: BTreeSet<Vec<String>> = paths.keys().filter(|path| path.len() > 1).map(|path| path.iter().take(path.len() - 1).cloned().collect()).collect();
    paths.iter().map(|(path, count)| json!({"path": path.join("/"), "name": path.last(), "depth": path.len() - 1, "count": count, "folder": parents.contains(path)})).collect()
}

/// A note with its versions, the newest first. A protected one is opened if the PIN was entered.
async fn versions(ctx: &ExtensionContext, account: &Account, id: &str) -> Result<Value, Fault> {
    let (note, snippets) = (format!("select=*&id={}", is(id)), format!("select=*&note_id={}&{THERE}&order=version.desc,id.asc", is(id)));
    let (note, snippets) = tokio::try_join!(account.read("notes", &note), account.read("snippets", &snippets))?;
    let note = note.first().ok_or_else(|| Fault::titled("Not Found", "This note is not in your account any more."))?;
    let mut rows: Vec<Value> = snippets
        .iter()
        .map(|row| json!({
            "id": text(row, "id"), "version": row["version"].as_u64().unwrap_or(0), "title": kit::line(text(row, "title")), "content": text(row, "content"),
            "favorite": row["favorite"] == true, "up": row["upvotes"].as_u64().unwrap_or(0) > 0, "down": row["downvotes"].as_u64().unwrap_or(0) > 0, "created": text(row, "created_at"),
        }))
        .collect();
    let mut locked = false;
    let mut minutes = 0;
    if note["is_protected"] == true {
        match pin::unlocked(ctx, Utc::now().timestamp()).await {
            None => {
                locked = true;
                rows.clear();
            }
            Some((key, left)) => {
                minutes = left;
                if !note["encrypted_content"].is_null() {
                    let opened = pin::open(&note["encrypted_content"], &key)
                        .ok_or_else(|| Fault::titled("Could Not Open This Note", "It could not be decrypted. If the PIN was changed, lock the notes and enter the new one.").with("Lock Protected Notes", "lock", Value::Null))?;
                    for row in &mut rows {
                        let Some(inside) = opened.iter().find(|one| one["id"] == row["id"]) else { continue };
                        row["title"] = json!(kit::line(text(inside, "title")));
                        row["content"] = json!(text(inside, "content"));
                    }
                }
            }
        }
    }
    Ok(json!({"note": brief(note, rows.len()), "rows": rows, "locked": locked, "minutes": minutes}))
}

async fn pin_settings(account: &Account) -> Result<Option<Value>, Fault> {
    let query = format!("select=pin_hash,pin_salt,pin_hint&user_id={}", is(&account.user));
    Ok(account.read("user_pin_settings", &query).await?.into_iter().next())
}

async fn fetch(ctx: &ExtensionContext, account: &Account, screen: &mut Value) -> Result<(), Fault> {
    let view = text(screen, "view").to_owned();
    match view.as_str() {
        "note" => {
            let found = versions(ctx, account, text(screen, "id")).await?;
            for key in ["note", "rows", "locked", "minutes"] {
                screen[key] = found[key].clone();
            }
            if found["locked"] == true {
                let settings = pin_settings(account).await?;
                screen["hint"] = json!(settings.map(|settings| kit::plain(text(&settings, "pin_hint"), 500)));
            }
        }
        "version" => {}
        "favorites" => {
            let (mut rows, chosen) = tokio::try_join!(notes(account), favorites(account))?;
            rows.retain(|note| chosen.contains(text(note, "id")));
            screen["rows"] = json!(rows);
        }
        _ => {
            let mut rows = notes(account).await?;
            match view.as_str() {
                "create" | "edit" => {
                    screen["tags"] = json!(all_tags(&rows));
                    return Ok(());
                }
                "tags" => rows = tree(&rows),
                "archive" => rows.retain(|note| note["hidden"] == true),
                _ => {
                    let tag = screen["tag"].as_str();
                    rows.retain(|note| note["hidden"] != true && tag.is_none_or(|tag| array(&note["tags"]).iter().any(|one| one == tag)));
                }
            }
            if view == "notes" {
                // The pinned ones come first, by the time they were pinned.
                let at = |note: &Value| if note["pinned"] == true { (0, kit::moment(text(note, "pinned_at")).map_or(0, |at| at.timestamp().saturating_neg())) } else { (1, 0) };
                rows.sort_by_key(at);
            }
            screen["rows"] = json!(rows);
        }
    }
    Ok(())
}

impl App for Notes {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "create-note" => json!({"view": "create"}),
            "quick-capture" => json!({"view": "capture"}),
            "browse-tags" => json!({"view": "tags", "local": true}),
            "favorites" => json!({"view": "favorites", "local": true}),
            "archive" => json!({"view": "archive", "local": true}),
            _ => json!({"view": "notes", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["guest"] = json!(false);
        if text(screen, "view") == "login" {
            return Ok(());
        }
        let mut stale = None;
        // A login that was refused is renewed once.
        for _ in 0..2 {
            let Some(account) = Account::open(ctx, stale.as_deref()).await? else { break };
            match fetch(ctx, &account, screen).await {
                Err(fault) if fault.title == ENDED => stale = Some(account.token),
                done => return done,
            }
        }
        screen["guest"] = json!(true);
        screen["rows"] = Value::Null;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["guest"] == true {
            return draw_welcome(view);
        }
        match text(screen, "view") {
            "login" => draw_login(screen, view),
            "create" => draw_create(screen, view),
            "capture" => draw_capture(screen, view),
            "edit" => draw_edit(screen, view),
            "version" => draw_version_form(screen, view),
            "tags" => draw_tags(screen, view),
            "note" if screen["locked"] == true => draw_pin(screen, view),
            "note" => draw_note(screen, view),
            _ => draw_notes(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "login" => return log_in(ctx, payload, screen).await,
            "logout" => {
                account::log_out(ctx).await?;
                return Ok(After::Changed("Logged out".into(), "Log in again to see your notes".into()));
            }
            "lock" => {
                pin::lock(ctx).await?;
                return Ok(After::Changed("Locked the protected notes".into(), String::new()));
            }
            "copy-version" => {
                let row = array(&screen["rows"]).iter().find(|row| row["id"] == data).ok_or_else(Fault::unknown)?;
                return copy(ctx, text(row, "content")).await;
            }
            "edit-version" => {
                let row = array(&screen["rows"]).iter().find(|row| row["id"] == data).ok_or_else(Fault::unknown)?;
                let old = json!({"id": row["id"], "title": row["title"], "content": row["content"]});
                return Ok(After::Push(json!({"view": "version", "note": screen["note"]["id"], "old": old})));
            }
            _ => {}
        }
        let account = Account::open(ctx, None).await?.ok_or_else(ended)?;
        match work(ctx, &account, verb, &data, payload, screen).await {
            // The service did nothing yet. With a renewed login the next attempt works.
            Err(fault) if fault.title == ENDED => Err(match Account::open(ctx, Some(&account.token)).await? {
                Some(_) => Fault::titled("Login Renewed", "Nothing was changed. Try once more."),
                None => ended(),
            }),
            done => done,
        }
    }
}

async fn copy(ctx: &ExtensionContext, content: &str) -> Result<After, Fault> {
    if content.is_empty() {
        return Err(Fault::titled("Nothing to Copy", "This version has no text."));
    }
    if !kit::copied(ctx, content).await {
        return Err(Fault::titled("Could Not Copy", "The clipboard did not take the text. Try again."));
    }
    Ok(After::Said("Copied to clipboard".into()))
}

async fn log_in(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (email, password) = (kit::entry(payload, "email"), text(&payload["formValues"], "password"));
    kit::typed(screen, payload);
    // The password is not part of the screen.
    if let Some(values) = screen["values"].as_object_mut() {
        values.remove("password");
    }
    let empty = |field: &str, value: &str| value.trim().is_empty().then(|| (field.to_owned(), format!("Enter your {field}")));
    kit::check(screen, [empty("email", email), empty("password", password)].into_iter().flatten().collect())?;
    account::log_in(ctx, email, password).await?;
    Ok(After::Done("Logged in".into(), String::new()))
}

/// Everything that needs the account.
async fn work(ctx: &ExtensionContext, account: &Account, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let changed = |title: &str, about: &str| Ok(After::Changed(title.into(), about.into()));
    let note = array(&screen["rows"]).iter().find(|row| row["id"] == *data).cloned();
    match verb {
        "unlock" => return unlock(ctx, account, payload, screen).await,
        "save-note" => return create_note(account, payload, screen).await,
        "save-capture" => return capture(account, payload, screen).await,
        "save-edit" => return edit_note(account, payload, screen).await,
        "save-version" => return save_version(account, payload, screen).await,
        _ => {}
    }
    let note = note.ok_or_else(Fault::unknown)?;
    let (id, title) = (text(&note, "id"), text(&note, "title"));
    match verb {
        "copy-latest" => {
            let found = versions(ctx, account, id).await?;
            if found["locked"] == true {
                return Err(Fault::titled("Protected Note", "View its snippets and enter your PIN first."));
            }
            let newest = array(&found["rows"]).first().ok_or_else(|| Fault::titled("Nothing to Copy", "This note has no snippets yet."))?;
            copy(ctx, text(newest, "content")).await
        }
        "pin" => {
            let pinned = note["pinned"] != true;
            let at = if pinned { json!(now()) } else { Value::Null };
            account.change("notes", id, json!({"pinned": pinned, "pinned_at": at, "updated_at": now()})).await?;
            changed(if pinned { "Pinned the note" } else { "Unpinned the note" }, title)
        }
        "archive" | "unarchive" => {
            let archive = verb == "archive";
            let at = if archive { json!(now()) } else { Value::Null };
            account.change("notes", id, json!({"archived": archive, "archived_at": at, "updated_at": now()})).await?;
            changed(if archive { "Archived the note" } else { "Took the note out of the archive" }, title)
        }
        "delete" => {
            if !kit::confirm(ctx, "Delete This Note?", &format!("“{title}” and all its versions disappear from your notes."), "Delete").await? {
                return Ok(After::Stay);
            }
            account.change("notes", id, json!({"deleted": true, "deleted_at": now(), "updated_at": now()})).await?;
            changed("Deleted the note", title)
        }
        "favorite" => {
            let row = mark(account, id).await?;
            let favorite = row["favorite"] != true;
            account.change("snippets", id, json!({"favorite": favorite})).await?;
            changed(if favorite { "Added to favorites" } else { "Removed from favorites" }, "")
        }
        "up" | "down" => {
            let row = mark(account, id).await?;
            let (this, other) = if verb == "up" { ("upvotes", "downvotes") } else { ("downvotes", "upvotes") };
            let voted = row[this].as_u64().unwrap_or(0) > 0;
            let vote = if voted { json!({this: 0}) } else { json!({this: 1, other: 0}) };
            account.change("snippets", id, vote).await?;
            changed(if voted { "Took the vote back" } else if verb == "up" { "Upvoted" } else { "Downvoted" }, "")
        }
        _ => Err(Fault::unknown()),
    }
}

/// How a version is marked now, which may differ from the screen.
async fn mark(account: &Account, id: &str) -> Result<Value, Fault> {
    let rows = account.read("snippets", &format!("select=favorite,upvotes,downvotes&id={}", is(id))).await?;
    rows.into_iter().next().ok_or_else(|| Fault::titled("Not Found", "This version is not there any more. Refresh to see what is."))
}

async fn unlock(ctx: &ExtensionContext, account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let entered = text(&payload["formValues"], "pin").to_owned();
    if entered.is_empty() {
        kit::check(screen, vec![("pin".into(), "Enter your PIN".into())])?;
    }
    let settings = pin_settings(account).await?.ok_or_else(|| Fault::titled("No PIN Yet", "Your account has no PIN. Set one in PromptNote on the web."))?;
    // An empty field for the next attempt.
    kit::reset(screen);
    if !pin::unlock(ctx, entered, settings, Utc::now().timestamp()).await? {
        screen["attempts"] = json!(screen["attempts"].as_u64().unwrap_or(0).saturating_add(1));
        kit::check(screen, vec![("pin".into(), "This is not your PIN".into())])?;
    }
    screen["attempts"] = Value::Null;
    Ok(After::Changed("Unlocked".into(), "Protected notes stay open for 15 minutes".into()))
}

/// An id that stays the same until the form was saved.
fn draft(screen: &mut Value, key: &str) -> Result<String, Fault> {
    if let Some(id) = screen[key].as_str() {
        return Ok(id.to_owned());
    }
    let id = new_id()?;
    screen[key] = json!(id);
    Ok(id)
}

fn content(payload: &Value, screen: &mut Value) -> Result<String, Fault> {
    kit::typed(screen, payload);
    let content = kit::entry(payload, "content");
    kit::check(screen, if content.is_empty() { vec![("content".into(), "Enter the text of the prompt".into())] } else { vec![] })?;
    Ok(content.to_owned())
}

/// The chosen tags and a new one, each once.
fn chosen_tags(payload: &Value) -> Vec<String> {
    let mut chosen: Vec<String> = vec![];
    for tag in kit::entries(payload, "tags").into_iter().chain([kit::entry(payload, "newTag").to_owned()]) {
        if !tag.is_empty() && !chosen.contains(&tag) {
            chosen.push(tag);
        }
    }
    chosen
}

fn titled(title: &str) -> String {
    if title.is_empty() { format!("Note {}", Local::now().format("%Y-%m-%d %H:%M")) } else { title.to_owned() }
}

async fn add_note(account: &Account, id: &str, title: &str, tags: Vec<String>) -> Result<(), Fault> {
    let at = now();
    account
        .add("notes", id, json!({"title": title, "tags": tags, "created_at": at, "updated_at": at, "deleted": false, "deleted_at": null, "archived": false, "archived_at": null, "pinned": false, "pinned_at": null}))
        .await
}

/// Adds a version after the last one of the note.
async fn add_version(account: &Account, id: &str, note: &str, title: &str, content: &str) -> Result<(), Fault> {
    let rows = account.read("snippets", &format!("select=id,version&note_id={}&{THERE}&order=version.desc,id.asc", is(note))).await?;
    // An attempt without an answer may have arrived. It keeps its number.
    let made = rows.iter().find(|row| row["id"] == id).and_then(|row| row["version"].as_u64());
    let last = rows.iter().filter_map(|row| row["version"].as_u64()).max().unwrap_or(0);
    let version = made.unwrap_or(last.saturating_add(1));
    let row = json!({"note_id": note, "version": version, "title": title, "content": content, "favorite": false, "upvotes": 0, "downvotes": 0, "created_at": now()});
    account.add("snippets", id, row).await?;
    touch(account, note).await;
    Ok(())
}

/// Moves the note up in the lists. The version itself is saved by now, so a failure is no problem.
async fn touch(account: &Account, note: &str) {
    let _ = account.change("notes", note, json!({"updated_at": now()})).await;
}

async fn create_note(account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let content = content(payload, screen)?;
    let (note, snippet) = (draft(screen, "new-note")?, draft(screen, "new-snippet")?);
    let title = titled(kit::entry(payload, "title"));
    add_note(account, &note, &title, chosen_tags(payload)).await?;
    add_version(account, &snippet, &note, "", &content).await.map_err(half)?;
    (screen["new-note"], screen["new-snippet"]) = (Value::Null, Value::Null);
    Ok(After::Done("Created the note".into(), title))
}

/// The note was made, its text was not.
fn half(fault: Fault) -> Fault {
    Fault { message: format!("The note was made, but its text was not saved. Save once more to finish it. {}", fault.message), ..fault }
}

async fn capture(account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let content = content(payload, screen)?;
    let snippet = draft(screen, "new-snippet")?;
    let chosen = kit::entry(payload, "noteId").to_owned();
    let known = array(&screen["rows"]).iter().find(|note| note["id"] == chosen.as_str() && note["protected"] != true).map(|note| text(note, "title").to_owned());
    let title = if let Some(title) = known {
        add_version(account, &snippet, &chosen, "", &content).await?;
        title
    } else if chosen == "new" || chosen.is_empty() {
        let (note, title) = (draft(screen, "new-note")?, titled(kit::entry(payload, "newNoteTitle")));
        add_note(account, &note, &title, vec![]).await?;
        add_version(account, &snippet, &note, "", &content).await.map_err(half)?;
        title
    } else {
        return Err(Fault::titled("Choose a Note", "The chosen note is not there any more."));
    };
    (screen["new-note"], screen["new-snippet"]) = (Value::Null, Value::Null);
    Ok(After::Done("Saved the snippet".into(), title))
}

async fn edit_note(account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let old = text(&screen["note"], "title").to_owned();
    let title = Some(kit::entry(payload, "title")).filter(|title| !title.is_empty()).unwrap_or(&old);
    let mut change = json!({"tags": chosen_tags(payload), "updated_at": now()});
    // The form shows a cleaned title. It is only sent if the user changed it.
    if title != old {
        change["title"] = json!(title);
    }
    account.change("notes", text(&screen["note"], "id"), change).await?;
    Ok(After::Done("Updated the note".into(), title.into()))
}

/// The form for a new version, or for changing one.
async fn save_version(account: &Account, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let content = content(payload, screen)?;
    let (note, title) = (text(screen, "note").to_owned(), kit::entry(payload, "title"));
    if let Some(id) = screen["old"]["id"].as_str() {
        let mut change = json!({"content": content});
        if title != text(&screen["old"], "title") {
            change["title"] = json!(title);
        }
        account.change("snippets", id, change).await?;
        touch(account, &note).await;
        return Ok(After::Done("Updated the snippet".into(), String::new()));
    }
    let id = draft(screen, "new-snippet")?;
    add_version(account, &id, &note, title, &content).await?;
    Ok(After::Done("Created the snippet".into(), String::new()))
}

fn feedback_and_logout(view: &mut View) -> Vec<String> {
    vec![view.action("Send Feedback", "open", FEEDBACK), view.action("Logout", "logout", Value::Null)]
}

fn in_web(view: &mut View, id: &str) -> String {
    let action = view.action("Open in Web", "open", format!("{WEB}/note/{}", crate::net::part(id)));
    kit::keys(view, &["cmd", "shift"], "o");
    action
}

fn draw_welcome(view: &mut View) -> Page {
    let entry = |id: &str, title: &str, subtitle: &str, sign: &str, action: String| Row { id, title, subtitle, icon: kit::glyph(sign), actions: vec![action], ..Row::default() }.build();
    let log_in = view.action("Log In with Email", "push", json!({"view": "login"}));
    let set = view.action("Set Password on Web", "open", format!("{WEB}/?action=set-password"));
    let create = view.action("Create Account", "open", WEB);
    let rows = vec![
        entry("login", "Log In with Email", "Use your email and password", "✉️", log_in),
        entry("set-password", "Set Password on Web", "If you signed up with Google or GitHub", "🔑", set),
        entry("create-account", "Create Account", "Sign up in the browser", "➕", create),
    ];
    Page::new("Welcome to PromptNote", kit::list(rows, json!({"searchBarPlaceholder": "Log in to see your notes"})))
}

fn draw_login(screen: &Value, view: &mut View) -> Page {
    let fields = vec![
        kit::input("email", "Email", screen, "", "you@example.com"),
        kit::field("PasswordField", "password", "Password", screen, json!(""), json!({})),
        kit::describe("", "The password is sent to PromptNote once and is not kept."),
    ];
    Page::new("Log In to PromptNote", kit::form(fields, vec![view.submit("Log In", "login", Value::Null)]))
}

fn draw_pin(screen: &Value, view: &mut View) -> Page {
    let mut fields = vec![
        kit::describe("Protected Note", &format!("“{}” opens with your PIN.", text(&screen["note"], "title"))),
        kit::field("PasswordField", "pin", "PIN", screen, json!(""), json!({})),
    ];
    if !text(screen, "hint").is_empty() {
        fields.push(kit::describe("Hint", text(screen, "hint")));
    }
    if let Some(attempts) = screen["attempts"].as_u64().and_then(|n| usize::try_from(n).ok()) {
        fields.push(kit::describe("Attempts", &kit::count(attempts, "failed attempt")));
    }
    fields.push(kit::describe("", "The PIN opens all protected notes for 15 minutes."));
    Page::new("Enter PIN", kit::form(fields, vec![view.submit("Unlock", "unlock", Value::Null)]))
}

fn draw_create(screen: &Value, view: &mut View) -> Page {
    let mut fields = vec![
        kit::input("title", "Title", screen, "", "Optional"),
        kit::field("TextArea", "content", "Content", screen, json!(""), json!({"placeholder": "The text of the prompt"})),
    ];
    fields.extend(tag_fields(screen, vec![]));
    let mut actions = vec![view.submit("Create Note", "save-note", Value::Null)];
    actions.extend(feedback_and_logout(view));
    Page::new("Create Note", kit::form(fields, actions))
}

fn tag_fields(screen: &Value, chosen: Vec<String>) -> Vec<Value> {
    let options: Vec<Value> = array(&screen["tags"]).iter().map(|tag| json!([tag, kit::line(tag.as_str().unwrap_or_default())])).collect();
    vec![
        kit::field("TagPicker", "tags", "Tags", screen, json!(chosen), json!({"options": options})),
        kit::input("newTag", "New Tag", screen, "", "Optional; ai/prompts puts prompts below ai"),
    ]
}

fn draw_edit(screen: &Value, view: &mut View) -> Page {
    let note = &screen["note"];
    let mut fields = vec![kit::input("title", "Title", screen, text(note, "title"), "")];
    fields.extend(tag_fields(screen, tags(note)));
    Page::new("Edit Note", kit::form(fields, vec![view.submit("Save Changes", "save-edit", Value::Null)]))
}

fn draw_capture(screen: &Value, view: &mut View) -> Page {
    let open = array(&screen["rows"]).iter().filter(|note| note["protected"] != true);
    let options: Vec<Value> = std::iter::once(json!(["new", "Create New Note"])).chain(open.map(|note| json!([note["id"], note["title"]]))).collect();
    let fields = vec![
        kit::field("TextArea", "content", "Content", screen, json!(""), json!({"placeholder": "Paste or type the prompt"})),
        kit::field("Dropdown", "noteId", "Save To", screen, json!("new"), json!({"options": options})),
        kit::input("newNoteTitle", "New Note Title", screen, "", "Optional, only for a new note"),
    ];
    Page::new("Quick Capture", kit::form(fields, vec![view.submit("Save Snippet", "save-capture", Value::Null), view.action("Logout", "logout", Value::Null)]))
}

fn draw_version_form(screen: &Value, view: &mut View) -> Page {
    let old = &screen["old"];
    let (page, button) = if old.is_object() { ("Edit Snippet", "Save Changes") } else { ("New Snippet", "Create Snippet") };
    let fields = vec![
        kit::input("title", "Title", screen, text(old, "title"), "Optional"),
        kit::field("TextArea", "content", "Content", screen, json!(text(old, "content")), json!({"placeholder": "The text of the prompt"})),
    ];
    Page::new(page, kit::form(fields, vec![view.submit(button, "save-version", Value::Null)]))
}

fn draw_tags(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| text(row, "path").to_owned());
    let mut rows = vec![];
    for tag in found {
        let (path, folder) = (text(tag, "path"), tag["folder"] == true);
        let mut actions = vec![view.action("View Notes", "push", json!({"view": "tag", "tag": path, "local": true})), kit::refresh(view)];
        actions.extend(feedback_and_logout(view));
        let count = tag["count"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let depth = tag["depth"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let mut row = Row {
            id: path,
            title: text(tag, "name"),
            subtitle: &if count > 0 { kit::count(count, "note") } else { String::new() },
            icon: kit::glyph(if folder { "📁" } else { "🏷️" }),
            accessories: vec![kit::tag(kit::line(path), "blue")],
            actions,
        }
        .build();
        // The title was cleaned of spaces at its start, but here they show the level.
        let name = text(&row["props"], "title").to_owned();
        row["props"]["title"] = json!(format!("{}{name}", "\u{2003}".repeat(depth.min(DEEP))));
        rows.push(row);
    }
    empty_page(screen, view, "Browse Tags", rows, ("No Tags Found", "Give your notes tags to find them here."), more)
}

/// A list with what stands in it when there is nothing.
fn empty_page(screen: &Value, view: &mut View, title: &str, rows: Vec<Value>, nothing: (&str, &str), more: bool) -> Page {
    let searching = !text(screen, "query").is_empty();
    let (heading, about) = if searching { ("No Results", "Nothing fits this search.") } else { nothing };
    let mut actions = vec![];
    if rows.is_empty() {
        if text(screen, "view") == "notes" {
            actions.push(view.action("Create Note", "push", json!({"view": "create"})));
        }
        actions.push(kit::refresh(view));
        actions.extend(feedback_and_logout(view));
    }
    let hint = if text(screen, "view") == "tags" { "Search tags" } else { "Search by title or tag" };
    Page::new(title, kit::list(kit::rows_or(rows, heading, about, &actions), kit::searched(hint, screen, more)))
}

fn note_row(note: &Value, kind: &str, view: &mut View) -> Value {
    let id = text(note, "id");
    let mut actions = vec![view.action("View Snippets", "push", json!({"view": "note", "id": id, "local": true})), view.action("Copy Latest Snippet", "copy-latest", id)];
    kit::key(view, "c");
    if kind == "archive" {
        actions.push(view.action("Unarchive", "unarchive", id));
        kit::key(view, "u");
    } else {
        actions.push(view.action("Edit Note", "push", json!({"view": "edit", "note": note})));
        kit::key(view, "e");
        actions.push(view.action(if note["pinned"] == true { "Unpin" } else { "Pin" }, "pin", id));
        kit::keys(view, &["cmd", "shift"], "p");
        actions.push(view.action("Archive", "archive", id));
        kit::keys(view, &["cmd", "shift"], "a");
    }
    actions.push(kit::danger(view, if kind == "archive" { "Delete Permanently" } else { "Delete" }, "delete", id));
    kit::key(view, "backspace");
    if kind == "notes" {
        actions.push(view.action("Create Note", "push", json!({"view": "create"})));
        kit::key(view, "n");
    }
    actions.extend([in_web(view, id), kit::refresh(view)]);
    actions.extend(feedback_and_logout(view));
    let tags = tags(note);
    let mut accessories = vec![];
    if note["protected"] == true {
        accessories.push(kit::note("🔒"));
    }
    if note["pinned"] == true {
        accessories.push(kit::note("📌"));
    }
    accessories.extend(tags.iter().take(2).map(|tag| kit::tag(kit::line(tag), "blue")));
    if tags.len() > 2 {
        accessories.push(kit::tag(format!("+{}", tags.len() - 2), "secondary"));
    }
    let versions = note["versions"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
    let at = if kind == "archive" { "archived" } else { "updated" };
    accessories.extend([kit::note(kit::count(versions, "snippet")), kit::note(kit::day(text(note, at)))]);
    Row { id, title: text(note, "title"), subtitle: &tags.join(", "), icon: kit::glyph("📝"), accessories, actions }.build()
}

fn draw_notes(screen: &Value, view: &mut View) -> Page {
    let kind = text(screen, "view");
    let words = |note: &Value| format!("{} {}", text(note, "title"), tags(note).join(" "));
    let (found, more) = kit::matching(screen, words);
    let (pinned, others): (Vec<&Value>, Vec<&Value>) = found.into_iter().partition(|note| kind == "notes" && note["pinned"] == true);
    let total = |pinned: bool| array(&screen["rows"]).iter().filter(|note| (kind == "notes" && note["pinned"] == true) == pinned && kit::fits(text(screen, "query"), &words(note))).count();
    let (page, section, nothing) = match kind {
        "archive" => ("Archived".to_owned(), "Archived Notes", ("No Archived Notes", "Notes you archive appear here.")),
        "favorites" => ("Favorites".to_owned(), "Notes with Favorite Snippets", ("No Favorite Snippets", "Mark a snippet as a favorite to see its note here.")),
        "tag" => (format!("Tag: {}", kit::line(text(screen, "tag"))), "Notes", ("No Notes", "No note has exactly this tag.")),
        _ => ("Search Notes".to_owned(), "Recent", ("No Notes Found", "Create your first note to see it here.")),
    };
    let mut rows = vec![];
    for (title, notes, count) in [("Pinned", pinned, total(true)), (section, others, total(false))] {
        if !notes.is_empty() {
            let children = notes.into_iter().map(|note| note_row(note, kind, view)).collect();
            rows.push(ui::section(&format!("{title} · {}", kit::count(count, "note")), children));
        }
    }
    empty_page(screen, view, &page, rows, nothing, more)
}

/// `950 chars`, `1.2k chars`
fn size(content: &str) -> String {
    let count = content.chars().count();
    if count < 1000 { format!("{count} chars") } else { format!("{}.{}k chars", count / 1000, count % 1000 / 100) }
}

fn draw_note(screen: &Value, view: &mut View) -> Page {
    let note = &screen["note"];
    let (id, protected) = (text(note, "id"), note["protected"] == true);
    let total = array(&screen["rows"]).len();
    let newest = array(&screen["rows"]).first().map(|row| text(row, "id"));
    let (found, more) = kit::matching(screen, |row| format!("Version {} {} {}", row["version"], text(row, "title"), text(row, "content")));
    // Escaping makes a text longer.
    let room = kit::room(found.len()) / 3;
    let mut rows = vec![];
    for row in found {
        let (this, content) = (text(row, "id"), text(row, "content"));
        let marked = [("favorite", "❤️"), ("up", "👍"), ("down", "👎")];
        let mut actions = vec![view.action("Copy to Clipboard", "copy-version", this)];
        kit::key(view, "c");
        if !protected {
            actions.push(new_version(view, id));
        }
        actions.push(view.action(if row["favorite"] == true { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", this));
        kit::key(view, "f");
        actions.push(view.action("Upvote", "up", this));
        kit::key(view, "arrowUp");
        actions.push(view.action("Downvote", "down", this));
        kit::key(view, "arrowDown");
        if !protected {
            actions.push(view.action("Edit Snippet", "edit-version", this));
            kit::key(view, "e");
        }
        actions.extend(note_actions(view, id, protected));
        let mut accessories = vec![];
        if newest == Some(this) {
            accessories.push(kit::tag("Latest", "green"));
        }
        accessories.extend(marked.iter().filter(|(key, _)| row[*key] == true).map(|(_, sign)| kit::note(*sign)));
        accessories.extend([kit::note(kit::day(text(row, "created"))), kit::note(size(content))]);
        let version = format!("Version {}", row["version"]);
        let mut item = Row { id: this, title: &version, subtitle: text(row, "title"), icon: kit::glyph("📄"), accessories, actions }.build();
        let mut body = if text(row, "title").is_empty() { String::new() } else { format!("## {}\n\n", ui::escape_markdown(text(row, "title"))) };
        body.push_str(&kit::prose(&ui::bounded(content, room)));
        if content.len() > room {
            body.push_str("\n\n*The rest is left out here. Copying takes the whole text.*");
        }
        let mut facts = vec![
            kit::fact("Note", text(note, "title")),
            kit::fact("Tags", tags(note).join(", ")),
            kit::fact("Version", format!("{} ({total} in all)", row["version"])),
            kit::fact("Created", kit::day_and_time(text(row, "created"))),
            kit::fact("Note Updated", kit::day_and_time(text(note, "updated"))),
        ];
        if protected {
            facts.push(kit::fact("Protected", format!("Open for {} more min", screen["minutes"])));
        }
        kit::aside(&mut item, &body, &facts);
        rows.push(item);
    }
    let mut actions = vec![];
    if rows.is_empty() {
        if !protected {
            actions.push(new_version(view, id));
        }
        actions.extend(note_actions(view, id, protected));
    }
    let (title, about) = if total == 0 { ("No Snippets Yet", "This note has no text so far.") } else { ("No Results", "No version fits this search.") };
    let mut props = kit::searched("Search versions", screen, more);
    props["isShowingDetail"] = json!(!rows.is_empty());
    Page::new(text(note, "title"), kit::list(kit::rows_or(rows, title, about, &actions), props))
}

fn new_version(view: &mut View, note: &str) -> String {
    let id = view.action("Create New Version", "push", json!({"view": "version", "note": note}));
    kit::key(view, "n");
    id
}

fn note_actions(view: &mut View, id: &str, protected: bool) -> Vec<String> {
    let mut actions = vec![in_web(view, id), kit::refresh(view)];
    if protected {
        actions.push(view.action("Lock Protected Notes", "lock", Value::Null));
        kit::keys(view, &["cmd", "shift"], "l");
    }
    actions.extend(feedback_and_logout(view));
    actions
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Notes, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_make_a_tree() {
        let notes = [json!({"tags": ["b", "a/x", "a/x/1"]}), json!({"tags": ["a/x", 5, ""]}), json!({"tags": ["a/x", "old"], "hidden": true}), json!({"tags": null})];
        let rows: Vec<String> = tree(&notes).iter().map(|row| format!("{}|{}|{}|{}", row["path"].as_str().unwrap(), row["depth"], row["count"], row["folder"])).collect();
        assert_eq!(rows, ["a|0|0|true", "a/x|1|2|true", "a/x/1|2|1|false", "b|0|1|false", "old|0|0|false"]);
        assert_eq!(tree(&[json!({"tags": ["/".repeat(5000)]})]).len(), DEEP);
        assert_eq!(all_tags(&notes), ["a/x", "a/x/1", "b", "old"]);
    }

    #[test]
    fn new_and_chosen_tags_are_sent_once() {
        let payload = json!({"formValues": {"tags": ["a", "b"], "newTag": " b "}});
        assert_eq!(chosen_tags(&payload), ["a", "b"]);
        assert_eq!(chosen_tags(&json!({"formValues": {"newTag": "ai/x"}})), ["ai/x"]);
        assert!(chosen_tags(&Value::Null).is_empty());
    }

    #[test]
    fn sizes_and_titles() {
        assert_eq!([size("тай"), size(&"a".repeat(1250)), size(&"a".repeat(20_000))], ["3 chars", "1.2k chars", "20.0k chars"]);
        assert_eq!(titled("x"), "x");
        assert!(titled("").starts_with("Note 20"));
    }

    #[test]
    fn odd_rows_do_not_break_a_list() {
        assert_eq!(brief(&Value::Null, 0)["title"], "");
        assert_eq!(brief(&json!({"title": "a\u{202e}\nb", "tags": "x", "pinned": 1}), 2)["title"], "a b");
    }
}
