//! Himalaya: the mails of one account of the Himalaya command line program. `sync` saves the
//! envelopes, `envelopes` shows them, `reset` forgets them.
mod cli;

use crate::{body, kit::{self, text, After, App, Fault, Page, Row, View}};
use cli::Himalaya;
use serde_json::{json, Value};
use std::{sync::Arc, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "mail";
const MOST_FOLDERS: usize = 200;
const MOST_SAVED: usize = 4000;
/// Rows in one view, however often more are asked for.
const MOST_SHOWN: usize = 500;
const PATIENCE: Duration = Duration::from_secs(60);
/// Below the time limit of the command.
const WHOLE_SYNC: Duration = Duration::from_secs(240);

struct Mail<'a>(&'a Value);

// --- the saved envelopes ------------------------------------------------------------------------

/// The same message is often in several folders. Ids count per folder, so the same id alone does
/// not make two envelopes the same. The inbox gives way to a more telling folder.
fn unique(all: Vec<Value>) -> Vec<Value> {
    let mut known = std::collections::HashMap::new();
    let mut kept: Vec<Value> = vec![];
    for envelope in all {
        let key = json!([envelope["id"], envelope["at"], envelope["subject"], envelope["from"]]).to_string();
        match known.get(&key).and_then(|at: &usize| kept.get_mut(*at)) {
            Some(old) if text(old, "folder") == "INBOX" => *old = envelope,
            Some(_) => {}
            None => {
                known.insert(key, kept.len());
                kept.push(envelope);
            }
        }
    }
    kept.sort_by_key(|envelope| std::cmp::Reverse(envelope["at"].as_i64()));
    kept.truncate(MOST_SAVED);
    kept
}

/// Fetches the folders and their envelopes, and says how much came.
async fn sync(ctx: &ExtensionContext, preferences: &Value) -> Result<String, Fault> {
    let began = Instant::now();
    let himalaya = Arc::new(Himalaya::new(preferences).await?);
    let folders = himalaya.folders(PATIENCE).await?;
    if folders.is_empty() {
        return Err(Fault::titled("No Folders", "Himalaya lists no folder for this account."));
    }
    let names: Vec<String> = folders.iter().map(|folder| text(folder, "name").to_owned()).collect();
    let results = kit::fan_out(names, 5, |name| {
        let himalaya = himalaya.clone();
        async move {
            let left = WHOLE_SYNC.saturating_sub(began.elapsed());
            himalaya.envelopes(&name, left.min(PATIENCE)).await
        }
    })
    .await;
    let failed = results.iter().filter(|result| result.is_err()).count();
    if failed == results.len() {
        // Nothing came: what was saved before is better than nothing.
        return Err(results.into_iter().find_map(Result::err).unwrap_or_else(|| "Himalaya sent nothing".into()));
    }
    let all: Vec<Value> = results.into_iter().flatten().flatten().collect();
    let total = all.len();
    let envelopes = unique(all);
    let mut said = format!("{} unique envelopes from {total} total ({})", envelopes.len(), kit::count(folders.len(), "folder"));
    if failed > 0 {
        said.push_str(&format!(". {} could not be read", kit::count(failed, "folder")));
    }
    let new = json!({"account": himalaya.account, "envelopes": envelopes, "folders": folders, "lastSync": chrono::Utc::now().to_rfc3339()});
    sdk::update_store(ctx, STORE, move |store| {
        *store = new;
        Ok(())
    })
    .await?;
    Ok(said)
}

/// Takes one envelope out of the saved ones. After a move it has another id in the new folder.
async fn forget(ctx: &ExtensionContext, mail: &Value) -> Result<(), String> {
    let (id, folder) = (mail["id"].clone(), mail["folder"].clone());
    sdk::update_store(ctx, STORE, move |store| {
        if let Some(envelopes) = store["envelopes"].as_array_mut() {
            envelopes.retain(|known| known["id"] != id || known["folder"] != folder);
        }
        Ok(())
    })
    .await
    .map(|_| ())
}

// --- what is shown ------------------------------------------------------------------------------

fn or<'a>(value: &'a str, other: &'a str) -> &'a str {
    if value.is_empty() { other } else { value }
}

fn subject(mail: &Value) -> &str {
    or(text(mail, "subject"), "(No Subject)")
}

fn local(at: &Value) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::from_timestamp(at.as_i64()?, 0).map(|at| at.with_timezone(&chrono::Local))
}

fn day(at: Option<chrono::DateTime<chrono::Local>>, today: chrono::NaiveDate) -> String {
    let Some(date) = at.map(|at| at.date_naive()) else { return "Unknown Date".into() };
    if date == today {
        return "Today".into();
    }
    if today.pred_opt() == Some(date) { "Yesterday".into() } else { date.format("%A, %B %-d, %Y").to_string() }
}

fn folder_icon(about: &str) -> Value {
    let low = about.to_lowercase();
    let name = ["inbox", "sent", "trash", "draft"].into_iter().find(|role| low.contains(role));
    let name = match name {
        Some("inbox") => "envelope",
        Some("sent") => "arrow-right",
        Some("trash") => "trash",
        Some("draft") => "pencil",
        _ => "folder",
    };
    kit::icon(name, "secondary")
}

/// The saved envelopes that fit the folder and the search.
fn chosen(screen: &Value) -> Vec<&Value> {
    let (folder, query) = (text(screen, "folder"), text(screen, "query"));
    let fits = |mail: &&Value| (folder.is_empty() || mail["folder"] == folder) && kit::hit(query, &[text(mail, "subject"), text(mail, "from"), text(mail, "to")]);
    kit::array(&screen["envelopes"]).iter().filter(fits).collect()
}

fn marks(mail: &Value) -> Vec<Value> {
    let has = |flag: &str| kit::array(&mail["flags"]).iter().any(|known| known == flag);
    let mut marks = vec![];
    for (flag, mark) in [("flagged", kit::tag("Flagged", "red")), ("answered", kit::note("Replied")), ("draft", kit::note("Draft"))] {
        if has(flag) {
            marks.push(mark);
        }
    }
    if mail["attachment"] == true {
        marks.push(kit::note("Attachment"));
    }
    marks
}

/// The actions that a mail has in the list and on its own.
fn actions(mail: &Value, view: &mut View, move_with: &str) -> Vec<String> {
    let mut ids = vec![kit::danger(view, "Delete Email", "delete", mail.clone())];
    ids.push(view.action("Move Email", move_with, json!({"kind": "move", "mail": mail})));
    kit::key(view, "m");
    ids.push(kit::copy(view, "Copy Subject", subject(mail), "Subject copied"));
    ids.push(kit::copy(view, "Copy ID", text(mail, "id"), "ID copied"));
    ids.push(kit::copy(view, "Copy Sender", or(text(mail, "from"), "Unknown"), "Sender copied"));
    ids
}

fn synced(screen: &Value) -> String {
    let at = kit::moment(text(screen, "synced"), kit::MINUTE);
    if at.is_empty() { String::new() } else { format!("Last synced: {at}") }
}

fn draw_list(screen: &Value, view: &mut View) -> Page {
    let mails = chosen(screen);
    let limit = screen["limit"].as_u64().and_then(|limit| usize::try_from(limit).ok()).unwrap_or(kit::ROWS);
    let today = chrono::Local::now().date_naive();
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for mail in mails.into_iter().take(limit) {
        let at = local(&mail["at"]);
        let mut ids = vec![view.action("Show Details", "push", json!({"kind": "mail", "mail": mail}))];
        ids.extend(actions(mail, view, "push"));
        ids.push(view.action("Sync Now", "sync", Value::Null));
        ids.push(kit::refresh(view));
        let seen = kit::array(&mail["flags"]).iter().any(|flag| flag == "seen");
        let icon = if seen { kit::icon("circle", "secondary") } else { kit::icon("circle-filled", "blue") };
        let mut accessories = marks(mail);
        accessories.push(kit::note(or(text(mail, "from"), "Unknown")));
        accessories.push(kit::note(at.map(|at| at.format(kit::MINUTE).to_string()).unwrap_or_default()));
        let id = format!("{}/{}", text(mail, "folder"), text(mail, "id"));
        let row = Row { id: &id, title: subject(mail), icon, accessories, actions: ids, ..Row::default() }.build();
        let day = day(at, today);
        match sections.last_mut().filter(|(title, _)| *title == day) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((day, vec![row])),
        }
    }
    let synced = synced(screen);
    let mut children: Vec<Value> = sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect();
    if let Some(first) = children.first_mut() {
        first["props"]["subtitle"] = json!(synced);
    } else {
        let ids = [view.action("Sync Now", "sync", Value::Null), kit::refresh(view)];
        let hint = or(&synced, "Fetch your mails with “Sync Now” or the Sync command.");
        children.push(ui::empty("List.EmptyView", "No Emails Found", hint, &ids));
    }
    let folders = kit::array(&screen["folders"]).iter().map(|folder| (text(folder, "name"), text(folder, "name")));
    let folders = view.dropdown("Filter by folder", text(screen, "folder"), "folder", std::iter::once(("", "All Folders")).chain(folders));
    Page::new("Email Envelopes", kit::list(children, json!({"searchBarPlaceholder": "Search subject or sender", "searchBarAccessory": folders})))
}

impl App for Mail<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "list", "server": true, "limit": kit::ROWS})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "list" => {
                if screen["appending"] == true {
                    screen["limit"] = json!(screen["limit"].as_u64().unwrap_or_default() + kit::ROWS as u64);
                } else {
                    screen["limit"] = json!(kit::ROWS);
                }
                if screen["searching"] != true && screen["appending"] != true {
                    let store = sdk::read_store(ctx, STORE).await?;
                    // Mails of another account must not be touched with this one.
                    let own = store["account"] == text(self.0, "defaultAccount").trim();
                    for (field, name) in [("envelopes", "envelopes"), ("folders", "folders"), ("synced", "lastSync")] {
                        screen[field] = if own { store[name].clone() } else { Value::Null };
                    }
                }
                if screen["folder"].is_null() {
                    let given = text(self.0, "defaultFolder").trim();
                    let known = kit::array(&screen["folders"]).iter().map(|folder| text(folder, "name")).find(|name| name.eq_ignore_ascii_case(given));
                    screen["folder"] = json!(known.unwrap_or(given));
                }
                let limit = screen["limit"].as_u64().unwrap_or_default();
                screen["more"] = json!(chosen(screen).len() as u64 > limit && limit < MOST_SHOWN as u64);
            }
            "mail" => {
                let mail = screen["mail"].clone();
                let (words, html) = Himalaya::new(self.0).await?.read(text(&mail, "id"), text(&mail, "folder"), PATIENCE).await?;
                screen["body"] = json!(body::markdown(&html, &words));
            }
            _ => screen["folders"] = sdk::read_store(ctx, STORE).await?["folders"].clone(),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mail = &screen["mail"];
        match text(screen, "kind") {
            "list" => draw_list(screen, view),
            "mail" => {
                let at = local(&mail["at"]).map(|at| at.format(kit::MINUTE).to_string()).unwrap_or("Unknown".into());
                let rows = [("From", or(text(mail, "from"), "Unknown").to_owned()), ("To", or(text(mail, "to"), "Unknown").to_owned()), ("Date", at), ("Folder", text(mail, "folder").to_owned())];
                let mut ids = actions(mail, view, "swap");
                ids.push(kit::refresh(view));
                let content = or(text(screen, "body"), "_This message has no text._");
                Page::new(subject(mail), kit::detail(&format!("# {}\n\n{content}", ui::escape_markdown(subject(mail))), &rows, ids))
            }
            _ => {
                let mut rows = vec![];
                for folder in kit::array(&screen["folders"]).iter().filter(|folder| folder["name"] != mail["folder"]) {
                    let (name, about) = (text(folder, "name"), text(folder, "about"));
                    let ids = vec![view.action("Move to This Folder", "move", name)];
                    rows.push(Row { id: name, title: name, icon: folder_icon(about), accessories: vec![kit::note(about)], actions: ids, ..Row::default() }.build());
                }
                if rows.is_empty() {
                    rows.push(ui::empty("List.EmptyView", "No Other Folder", "Run the Sync command to fetch your folders.", &[]));
                }
                Page::new("Move Email", kit::list(rows, json!({"searchBarPlaceholder": "Search folders"})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "folder" => {
                screen["folder"] = json!(kit::choice(payload));
                Ok(After::Reload)
            }
            "swap" => Ok(After::Replace(data, String::new(), String::new())),
            "sync" => {
                let said = sync(ctx, self.0).await?;
                Ok(After::Changed("Sync Completed".into(), said))
            }
            "delete" => {
                let question = format!("“{}” in the folder {}", subject(&data), text(&data, "folder"));
                if !kit::confirm(ctx, "Delete This Email?", &question, "Delete").await? {
                    return Ok(After::Redraw);
                }
                Himalaya::new(self.0).await?.delete(text(&data, "id"), text(&data, "folder"), PATIENCE).await.map_err(doubtful)?;
                forget(ctx, &data).await?;
                let said = ("Email Deleted".to_owned(), subject(&data).to_owned());
                Ok(if text(screen, "kind") == "mail" { After::Done(said.0, said.1) } else { After::Changed(said.0, said.1) })
            }
            _ => {
                let target = data.as_str().unwrap_or_default();
                let mail = screen["mail"].clone();
                Himalaya::new(self.0).await?.relocate(text(&mail, "id"), text(&mail, "folder"), target, PATIENCE).await.map_err(doubtful)?;
                forget(ctx, &mail).await?;
                Ok(After::Done("Email Moved".into(), format!("It is in {target} now. Sync to see it there.")))
            }
        }
    }
}

/// After a change that ran out of time.
fn doubtful(fault: Fault) -> Fault {
    if !fault.unsure {
        return fault;
    }
    Fault { message: "Himalaya took too long. It may still have happened: sync before you try again.".into(), ..fault }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == "envelopes" {
        return kit::serve(&Mail(preferences), ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command == "sync" {
        return Ok(sdk::no_view(&format!("Sync completed: {}", sync(ctx, preferences).await?)));
    }
    sdk::update_store(ctx, STORE, |store| {
        *store = json!({});
        Ok(())
    })
    .await?;
    Ok(sdk::no_view("All cached mail data was removed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(id: &str, folder: &str, at: i64, subject: &str) -> Value {
        json!({"id": id, "folder": folder, "at": at, "subject": subject, "from": "Ann"})
    }

    #[test]
    fn only_the_same_message_counts_once() {
        let all = vec![mail("1", "INBOX", 5, "a"), mail("1", "Work", 5, "a"), mail("1", "Sent", 9, "b"), mail("1", "Other", 5, "a")];
        let kept = unique(all);
        assert_eq!(kept.iter().map(|mail| text(mail, "folder")).collect::<Vec<_>>(), ["Sent", "Work"]);
    }

    #[test]
    fn days_have_names() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let at = |raw: &str| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M").unwrap().and_local_timezone(chrono::Local).earliest();
        assert_eq!((day(at("2026-06-10 12:00"), today), day(at("2026-06-09 12:00"), today)), ("Today".into(), "Yesterday".into()));
        assert_eq!((day(at("2026-06-01 12:00"), today), day(None, today)), ("Monday, June 1, 2026".into(), "Unknown Date".into()));
        assert!(local(&json!(i64::MAX)).is_none() && local(&json!("x")).is_none());
    }

    #[test]
    fn folder_and_search_choose_the_mails() {
        let screen = json!({"envelopes": [mail("1", "A", 1, "Bill June"), mail("2", "B", 1, "bill"), 7], "folder": "A", "query": "june BILL"});
        assert_eq!(chosen(&screen).len(), 1);
        assert_eq!(chosen(&json!({"envelopes": screen["envelopes"], "folder": "", "query": "ann"})).len(), 2);
        assert_eq!(marks(&json!({"flags": ["flagged", "draft"], "attachment": true})).len(), 3);
        assert_eq!(folder_icon("\\HasNoChildren, \\Sent")["source"], "raycast-arrow-right");
    }
}
