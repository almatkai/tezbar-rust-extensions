//! Ente Auth: one-time codes from an Ente account or from an export of Ente's command line
//! program. Secrets are kept encrypted and stay in this process; screens and actions only know
//! the codes of the moment and the ids of entries.
mod cli;
mod cloud;
mod crypto;
mod icons;

use crate::{
    otp::Entry,
    secrets,
    shared::{self, aside, entered, field, labels, row, steady, top, Step, ASIDE},
};
use cloud::{Attempt, Fail, Next, Opened, Session};
use icons::Icons;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "ente-auth";
const SHOWN: usize = 300;
const PROGRAM: &str = "https://github.com/ente-io/ente/tree/main/cli#readme";

// ---- What is kept ----

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Safe {
    /// Codes come from the account and not from an import.
    cloud: bool,
    session: Option<Session>,
    imported: Vec<Entry>,
    icons: bool,
}

async fn safe(ctx: &ExtensionContext) -> Result<Safe, String> {
    serde_json::from_value(secrets::load(ctx, STORE).await?).map_err(|_| "The saved Ente data is damaged".into())
}

async fn keep(ctx: &ExtensionContext, change: impl FnOnce(&mut Safe) + Send + 'static) -> Result<(), String> {
    secrets::update(ctx, STORE, move |value| {
        let mut safe: Safe = serde_json::from_value(value.clone()).map_err(|_| "The saved Ente data is damaged")?;
        change(&mut safe);
        *value = json!(safe);
        Ok(())
    })
    .await
}

fn cache(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("ente-entries.json")
}

fn collection(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("ente-icons.json")
}

async fn may_leave(ctx: &ExtensionContext) -> Result<bool, String> {
    let text = "The account's codes are removed from this computer. They stay in Ente.";
    shared::confirm(ctx, "Sign out of Ente?", text, "Sign Out").await
}

/// Forgets the account here, then ends the session at the server.
async fn leave(ctx: &ExtensionContext, cloud: bool) -> Result<(), String> {
    let old = safe(ctx).await?.session;
    keep(ctx, move |safe| {
        safe.session = None;
        safe.cloud = cloud;
    })
    .await?;
    let _ = tokio::fs::remove_file(cache(ctx)).await;
    if let Some(old) = old {
        cloud::sign_out(&old).await;
    }
    Ok(())
}

async fn launch(ctx: &ExtensionContext, command: &str) -> CoreResult {
    ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": {}})).await?;
    Ok(sdk::unchanged())
}

// ---- Get TOTP ----

/// One entry with the id of its row.
#[derive(Clone)]
struct Item {
    id: String,
    /// Names the entry in the list of uses without saying what it is.
    mark: String,
    entry: Entry,
}

/// The open list of one session.
#[derive(Clone, Default)]
struct Held {
    cloud: bool,
    session: Option<Session>,
    items: Vec<Item>,
    status: String,
    problem: String,
    time: Option<i64>,
    imported: bool,
    /// `None` while pictures are off.
    icons: Option<Icons>,
}

fn all_held() -> MutexGuard<'static, BTreeMap<String, Held>> {
    static ALL: Mutex<BTreeMap<String, Held>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

fn change(session: &str, work: impl FnOnce(&mut Held)) {
    if let Some(held) = all_held().get_mut(session) {
        work(held);
    }
}

fn mark(entry: &Entry) -> String {
    let hash = Sha256::digest(format!("{}\n{}", entry.issuer, entry.name));
    hash.iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

fn items(entries: Vec<(String, Entry)>, visits: &Value) -> Vec<Item> {
    let made = entries.into_iter().map(|(id, entry)| Item { id, mark: mark(&entry), entry });
    let mut ranked: Vec<(f64, Item)> = made.map(|item| (shared::rank(visits, &item.mark), item)).collect();
    // Equal ranks keep the order that Ente gives.
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn odd(count: usize) -> String {
    if count == 0 { String::new() } else { format!("{} could not be read. Check it in Ente Auth.", if count == 1 { "1 entry".into() } else { format!("{count} entries") }) }
}

impl Held {
    fn fill(&mut self, opened: Opened, visits: &Value, status: &str) {
        self.items = items(opened.entries, visits);
        self.time = Some(opened.time);
        self.problem = odd(opened.odd);
        self.status = status.into();
    }
}

/// Loads the account in the background, so that the saved entries can be used meanwhile.
fn sync(ctx: &ExtensionContext, id: &str, session: Session) -> Result<(), String> {
    change(id, |held| held.status = "Syncing".into());
    let (own, id) = (ctx.clone(), id.to_owned());
    ctx.spawn(async move {
        let result = cloud::sync(&cache(&own), &session).await;
        let visits = shared::visits(&own).await;
        if matches!(result, Err(Fail::SignedOut)) {
            let ended = session.clone();
            let forget = keep(&own, move |safe| {
                // Another account may be there by now.
                if safe.session.as_ref() == Some(&ended) {
                    safe.session = None;
                }
            });
            // The next sync tries this again.
            let _ = forget.await;
            let _ = tokio::fs::remove_file(cache(&own)).await;
        }
        change(&id, |held| {
            if held.session.as_ref() != Some(&session) {
                return;
            }
            match result {
                Ok(opened) => held.fill(opened, &visits, "Up to date"),
                Err(fail) => {
                    held.status = if matches!(fail, Fail::Offline(_)) { "Offline" } else { "Sync failed" }.into();
                    if fail == Fail::SignedOut {
                        held.session = None;
                        held.items.clear();
                    }
                    held.problem = fail.into();
                }
            }
        });
        let _ = own.invalidate();
    })
}

async fn open(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let safe = safe(ctx).await?;
    let visits = shared::visits(ctx).await;
    let icons = if safe.icons {
        let file = collection(ctx);
        Some(shared::blocking(move || Ok(icons::saved(&file))).await?)
    } else {
        None
    };
    let mut held = Held { cloud: safe.cloud, imported: !safe.imported.is_empty(), icons, session: safe.session.clone().filter(|_| safe.cloud), ..Held::default() };
    if let Some(session) = held.session.clone() {
        let file = cache(ctx);
        match shared::blocking(move || cloud::saved(&file, &session)).await {
            Ok(Some(opened)) => held.fill(opened, &visits, ""),
            Ok(None) => {}
            Err(reason) => held.problem = reason,
        }
    } else if !safe.cloud {
        let entries = safe.imported.into_iter().enumerate().map(|(place, entry)| (format!("i{place}"), entry)).collect();
        held.items = items(entries, &visits);
    }
    let session = held.session.clone();
    all_held().insert(id.to_owned(), held);
    session.map_or(Ok(()), |session| sync(ctx, id, session))
}

fn ago(time: i64) -> String {
    let minutes = shared::now().saturating_sub(time).max(0) / 60;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

/// The actions that have nothing to do with one entry.
fn manage(view: &mut ui::View, held: &Held) -> Vec<String> {
    let mut actions = vec![];
    let mut add = |title: &str, verb: &str| actions.push(steady(view, title, verb, Value::Null));
    if held.session.is_some() {
        add("Sync Now", "sync");
    } else {
        add("Sign In to Ente", "sign-in");
    }
    if !held.cloud {
        add("Import Entries Again", "import");
    }
    if held.cloud {
        add("Use Imported Entries", "use-imported");
    }
    if held.imported {
        add("Remove Imported Entries", "remove-imported");
    }
    if !held.items.is_empty() {
        add(if held.icons.is_some() { "Hide Service Icons" } else { "Show Service Icons" }, "icons");
    }
    if held.session.is_some() {
        add("Sign Out of Ente", "sign-out");
    }
    actions
}

fn draw(state: &mut Value, held: &Held, payload: &Value) -> Value {
    let mut view = ui::View::default();
    let common = manage(&mut view, held);
    if held.items.is_empty() {
        let (title, text) = if held.cloud && held.session.is_none() {
            ("Sign in to Ente", "Your codes come from your Ente account. Sign in, or use entries from an import.")
        } else if held.status == "Syncing" {
            ("Loading your codes", "Tezbar gets them from Ente.")
        } else if held.cloud {
            ("No codes", "This Ente account has no codes that Tezbar can show.")
        } else {
            ("No codes yet", "Sign in to Ente, or run Import Secrets to take entries from Ente's command line program.")
        };
        return shared::notice(state, view, title, if held.problem.is_empty() { text } else { &held.problem }, &common, None);
    }
    let now = shared::now();
    let copy_first = shared::preference(payload, "primaryAction") == "copy";
    let rows = held.items.iter().take(SHOWN).filter_map(|item| {
        let (otp, entry) = (&item.entry.otp, &item.entry);
        let (code, next, left) = (otp.code(now)?, otp.code(now + otp.step())?, otp.left(now));
        let action = |view: &mut ui::View, title: &str, verb: &str| steady(view, title, verb, item.id.as_str());
        let mut actions = vec![action(&mut view, "Paste Current", "paste-code"), action(&mut view, "Copy Current", "copy-code")];
        if copy_first {
            actions.reverse();
        }
        actions.extend([action(&mut view, "Copy Next", "copy-next"), action(&mut view, "Reset Ranking", "forget")]);
        actions.extend(common.iter().cloned());
        let title = if entry.issuer.is_empty() { &entry.name } else { &entry.issuer };
        let picture = held.icons.as_ref().and_then(|icons| icons.of(&entry.issuer));
        let warning = if left <= 10 { "⏳ " } else { "" };
        let mut row = row(&item.id, if title.is_empty() { "One-time code" } else { title }, &entry.name, picture.as_deref().unwrap_or("🔑"), &[format!("{warning}{left} s")], &actions);
        row["props"]["keywords"] = json!(entry.tags);
        let mut panel = labels(ASIDE, &[
            ("Current", code), ("Next", next), ("Username", entry.name.clone()), ("Algorithm", otp.algorithm.clone()),
            ("Digits", otp.digits.to_string()), ("Period", format!("{} s", otp.period)),
        ]);
        match web::safe_link(&entry.note) {
            Some(link) => panel.push(ui::node(&format!("{ASIDE}.Metadata.Link"), json!({"title": "Notes", "text": shared::clip(&entry.note, 200), "target": link}), vec![])),
            None => panel.extend(labels(ASIDE, &[("Notes", shared::clip(&entry.note, 500))])),
        }
        panel.extend(shared::tags(ASIDE, "Tags", &entry.tags));
        let server = held.session.as_ref().map(|session| session.origin.clone()).unwrap_or_default();
        panel.extend(labels(ASIDE, &[("Server", server), ("Problem", held.problem.clone())]));
        aside(&mut row, "", panel);
        Some(row)
    });
    let rows: Vec<Value> = rows.collect();
    let mut title = if held.cloud { held.status.clone() } else { "Imported entries".into() };
    if let Some(time) = held.time {
        title.push_str(&format!(" · Last sync {}", ago(time)));
    }
    if held.items.len() > SHOWN {
        title.push_str(&format!(" · {SHOWN} of {} entries", held.items.len()));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your codes", "isShowingDetail": true}), vec![ui::section(&title, rows)]);
    shared::finish(state, view, "Get TOTP", root)
}

async fn use_code(ctx: &ExtensionContext, held: &Held, id: &str, verb: &str) -> CoreResult {
    let item = held.items.iter().find(|item| item.id == id).ok_or("This entry is no longer there")?;
    let otp = &item.entry.otp;
    let time = shared::now() + if verb == "copy-next" { otp.step() } else { 0 };
    let code = otp.code(time).ok_or("The code could not be calculated. Check the clock of this computer.")?;
    let reply = if verb == "paste-code" {
        shared::paste(ctx, &code).await?;
        ui::hud("Pasted")
    } else {
        ui::copy_text(ctx, &code, "Code copied").await?
    };
    shared::visit(ctx, &item.mark).await;
    Ok(reply)
}

async fn codes(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let id = ui::text(payload, "sessionId").to_owned();
    let held = || all_held().get(&id).cloned().unwrap_or_default();
    match op {
        "extension:dispose-session" => {
            all_held().remove(&id);
            return Ok(sdk::unchanged());
        }
        "extension:refresh-session" => {
            let known = all_held().contains_key(&id);
            return Ok(if known && state["nav"].is_array() { draw(state, &held(), payload) } else { sdk::unchanged() });
        }
        _ => {}
    }
    let mut done = "";
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => {
            if op == "extension:run-command" || !all_held().contains_key(&id) {
                open(ctx, &id).await?;
            }
        }
        Step::Verb(verb, data) => match verb.as_str() {
            "paste-code" | "copy-code" | "copy-next" => return use_code(ctx, &held(), data.as_str().unwrap_or_default(), &verb).await,
            "forget" => {
                let mark = held().items.into_iter().find(|item| data == item.id.as_str()).map(|item| item.mark);
                shared::forget_visits(ctx, mark.into_iter().collect()).await?;
                done = "Ranking reset";
            }
            "sync" => {
                if let Some(session) = held().session {
                    sync(ctx, &id, session)?;
                }
            }
            "sign-in" | "import" => return launch(ctx, &verb).await,
            "sign-out" => {
                if !may_leave(ctx).await? {
                    return Ok(sdk::unchanged());
                }
                leave(ctx, true).await?;
                open(ctx, &id).await?;
                done = "Signed out";
            }
            "use-imported" => {
                let text = "Tezbar signs out of Ente and shows the entries from the last import.";
                if held().session.is_some() && !shared::confirm(ctx, "Use imported entries?", text, "Use Imported Entries").await? {
                    return Ok(sdk::unchanged());
                }
                leave(ctx, false).await?;
                open(ctx, &id).await?;
            }
            "remove-imported" => {
                let text = "Only the entries that Tezbar saved are deleted. The export file and your Ente account stay as they are.";
                if !shared::confirm(ctx, "Remove the imported entries?", text, "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                keep(ctx, |safe| safe.imported.clear()).await?;
                open(ctx, &id).await?;
                done = "Imported entries removed";
            }
            "icons" => {
                let show = held().icons.is_none();
                let icons = if show { Some(icons::load(&collection(ctx)).await?) } else { None };
                keep(ctx, move |safe| safe.icons = show).await?;
                change(&id, |held| held.icons = icons);
            }
            _ => return Ok(sdk::unchanged()),
        },
    }
    let reply = draw(state, &held(), payload);
    Ok(if done.is_empty() { reply } else { shared::say(reply, done) })
}

// ---- Sign In ----

fn attempts() -> MutexGuard<'static, BTreeMap<String, Attempt>> {
    static ALL: Mutex<BTreeMap<String, Attempt>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The code that somebody typed, with or without a space in the middle.
fn six(payload: &Value) -> Result<String, String> {
    let code: String = entered(payload, "code").chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) { Ok(code) } else { Err("Enter the code with six digits".into()) }
}

/// Goes on after an answer of Ente: to the next question or to the codes.
async fn proceed(ctx: &ExtensionContext, id: &str, state: &mut Value, mut attempt: Attempt, next: Next) -> Result<bool, String> {
    let ask = match next {
        Next::EmailCode => "email-code",
        Next::AppCode => "app-code",
        Next::Passkey => "passkey",
        Next::Done => match cloud::finish(&mut attempt).await {
            Ok(session) => {
                let _ = tokio::fs::remove_file(cache(ctx)).await;
                keep(ctx, move |safe| {
                    safe.session = Some(session);
                    safe.cloud = true;
                })
                .await?;
                attempts().remove(id);
                *state = json!({"nav": [{}]});
                return Ok(true);
            }
            Err(reason) => {
                *state = json!({"nav": [{}, {"ask": "password", "reason": reason}]});
                attempts().insert(id.to_owned(), attempt);
                return Ok(false);
            }
        },
    };
    // Back leads to the first question, because a used code is worth nothing.
    *state = json!({"nav": [{"email": attempt.email, "server": attempt.origin}, {"ask": ask, "server": attempt.origin}]});
    attempts().insert(id.to_owned(), attempt);
    Ok(false)
}

fn question(state: &mut Value) -> Value {
    let screen = top(state);
    let text = |key| ui::text(&screen, key);
    let mut view = ui::View::default();
    let code = |hint: &str| vec![field("TextField", "code", "Code", "", "Six digits"), shared::remark("Where it is", hint)];
    let (submit, fields) = match text("ask") {
        "passkey" => {
            let actions = [view.action("Use Another Account", "back", Value::Null), view.action("Open Ente in the Browser", "open", "https://web.ente.io")];
            let page = "# This account needs a passkey\n\nTezbar cannot do the passkey check of Ente.\n\nTurn on two-factor sign-in with an authenticator app in the settings of Ente, then sign in here again. The passkey can stay. You can also use Import Secrets.";
            return shared::finish(state, view, "Sign In to Ente", shared::detail(page, vec![], &actions));
        }
        "email-code" => (view.submit("Continue", "email-code", Value::Null), code("Ente sent it to your email address. Look into the spam folder too.")),
        "app-code" => (view.submit("Continue", "app-code", Value::Null), code("The authenticator app that guards your Ente account shows it.")),
        "password" => (view.submit("Sign In", "password", Value::Null), vec![shared::remark("Password", text("reason")), field("PasswordField", "password", "Password", "", "Of your Ente account")]),
        _ => {
            let server = if text("server") == cloud::ORIGIN { "" } else { text("server") };
            let fields = vec![
                field("TextField", "email", "Email", text("email"), "name@example.com"),
                field("PasswordField", "password", "Password", "", "Of your Ente account"),
                field("TextField", "server", "Server (Optional)", server, cloud::ORIGIN),
                shared::remark("Privacy", "The password stays on this computer: Ente only gets a proof of it. The keys of the account are kept encrypted here until you sign out."),
            ];
            (view.submit("Sign In", "begin", Value::Null), fields)
        }
    };
    shared::finish(state, view, "Sign In to Ente", shared::form(&[submit], fields))
}

async fn sign_in(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let id = ui::text(payload, "sessionId").to_owned();
    if op == "extension:dispose-session" {
        attempts().remove(&id);
        return Ok(sdk::unchanged());
    }
    let mut done = "";
    if let Step::Verb(verb, _) = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        let known = || attempts().get(&id).cloned().ok_or("Start again with your email address");
        let (attempt, next) = match verb.as_str() {
            "begin" => {
                let email = entered(payload, "email").to_lowercase();
                let whole = email.split_once('@').is_some_and(|(name, host)| !name.is_empty() && host.contains('.') && !host.contains('@'));
                if !whole || email.contains(char::is_whitespace) {
                    return Err("Enter your email address".into());
                }
                // Spaces can belong to a password.
                let password = ui::text(&payload["formValues"], "password");
                if password.is_empty() {
                    return Err("Enter the password of your Ente account".into());
                }
                cloud::begin(&cloud::origin(&entered(payload, "server"))?, &email, password).await?
            }
            "email-code" | "app-code" => {
                let mut attempt = known()?;
                let next = cloud::verify(&mut attempt, &six(payload)?, verb == "email-code").await?;
                (attempt, next)
            }
            "password" => (known()?.with_password(ui::text(&payload["formValues"], "password")), Next::Done),
            "codes" => return launch(ctx, "index").await,
            "sign-out" => {
                if !may_leave(ctx).await? {
                    return Ok(sdk::unchanged());
                }
                leave(ctx, true).await?;
                done = "Signed out";
                (Attempt::default(), Next::EmailCode)
            }
            _ => return Ok(sdk::unchanged()),
        };
        if done.is_empty() && proceed(ctx, &id, state, attempt, next).await? {
            done = "Signed in";
            // The page that follows has this as an action too.
            let _ = launch(ctx, "index").await;
        }
    }
    let reply = match safe(ctx).await?.session {
        Some(session) if top(state)["ask"].is_null() => {
            let mut view = ui::View::default();
            let actions = [view.action("Open Codes", "codes", Value::Null), view.action("Sign Out of Ente", "sign-out", Value::Null)];
            let page = format!("# You are signed in\n\nYour codes come from {} and are updated whenever you open Get TOTP.", ui::escape_markdown(&session.origin));
            shared::finish(state, view, "Sign In to Ente", shared::detail(&page, vec![], &actions))
        }
        _ => question(state),
    };
    Ok(if done.is_empty() { reply } else { shared::say(reply, done) })
}

// ---- Exports ----

fn no_program(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("How to Install It", "open", PROGRAM),
        view.action("Open Settings", "settings", Value::Null),
        view.action("Try Again", "refresh", Value::Null),
    ];
    shared::notice(state, view, "Ente's command line program is missing", cli::MISSING, &actions, None)
}

async fn export(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let file = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => cli::file(payload)?,
        Step::Verb(verb, _) if verb == "reveal" => {
            shared::reveal(ctx, &cli::file(payload)?).await?;
            return Ok(sdk::unchanged());
        }
        Step::Verb(verb, _) if verb == "import" => return launch(ctx, "import").await,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    match cli::export(payload, &file).await {
        Err(reason) if reason == cli::MISSING => return Ok(no_program(state)),
        Err(reason) => return Ok(shared::failed(state, "The export did not work", &reason)),
        Ok(()) => {}
    }
    let (entries, unread) = cli::entries(file.clone()).await?.ok_or("The Ente program did not write an export")?;
    let mut view = ui::View::default();
    let actions = [
        view.action("Show in Folder", "reveal", Value::Null),
        view.action("Import These Entries", "import", Value::Null),
        view.action("Export Again", "refresh", Value::Null),
    ];
    let names = entries.iter().take(SHOWN).map(|entry| format!("- {} — {}\n", ui::escape_markdown(&entry.issuer), ui::escape_markdown(&entry.name)));
    let count = if entries.len() == 1 { "1 entry".into() } else { format!("{} entries", entries.len()) };
    let page = format!(
        "# {count} exported\n\nThe file {} has the secrets of these entries in plain text. Delete it with Delete Export when you no longer need it. {}\n\n{}",
        ui::escape_markdown(&file.to_string_lossy()), odd(unread), names.collect::<String>()
    );
    Ok(shared::finish(state, view, "Export Secrets", shared::detail(&page, vec![], &actions)))
}

async fn import(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let file = cli::file(payload)?;
    // An export that is already there is good enough.
    let problem = cli::export(payload, &file).await.err();
    let Some((entries, unread)) = cli::entries(file.clone()).await? else {
        return Err(problem.unwrap_or_else(|| "The Ente program did not write an export".into()));
    };
    if entries.is_empty() {
        return Err(problem.unwrap_or_else(|| "The export has no codes that Tezbar can use".into()));
    }
    let count = entries.len();
    let signed_in = safe(ctx).await?.session.is_some();
    keep(ctx, move |safe| {
        safe.imported = entries;
        safe.cloud = safe.session.is_some();
    })
    .await?;
    let mut notes = vec![odd(unread)];
    if let Some(problem) = problem {
        notes.push(format!("They come from the export that was already there. {problem}"));
    }
    if signed_in {
        notes.push("Choose Use Imported Entries in Get TOTP to see them.".into());
    }
    if shared::checked(payload, "deleteExport") {
        if let Err(reason) = cli::delete(file).await {
            notes.push(reason);
        }
    }
    notes.retain(|note| !note.is_empty());
    Ok(ui::toast(&format!("{} imported", if count == 1 { "1 entry".into() } else { format!("{count} entries") }), &notes.join(" "), true))
}

async fn delete(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let file = cli::file(payload)?;
    let text = format!("{} is deleted for good and does not go to the trash, because it has your secrets in plain text.", file.display());
    if !shared::confirm(ctx, "Delete the export of Ente Auth?", &text, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    Ok(if cli::delete(file).await? { ui::toast("Export deleted", "", true) } else { ui::toast("There is no export", "Nothing was deleted.", true) })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "sign-in" => sign_in(ctx, op, payload, state).await,
        "export" => export(ctx, op, payload, state).await,
        "import" | "delete" if op != "extension:run-command" => Ok(sdk::unchanged()),
        "import" => import(ctx, payload).await,
        "delete" => delete(ctx, payload).await,
        _ => codes(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otp;

    fn entry(link: &str) -> Entry {
        otp::read(link).unwrap().unwrap()
    }

    #[test]
    fn screens_and_actions_have_no_secrets() {
        let entries = vec![("e1".to_owned(), entry("otpauth://totp/A:%D0%BC%D1%8B?secret=GEZDGNBVGY3TQOJQ")), ("e2".to_owned(), entry("otpauth://totp/?secret=MFRGGZDFMZTWQ2LK"))];
        let held = Held { items: items(entries, &json!({})), ..Held::default() };
        let mut state = json!({"nav": [{}]});
        let reply = draw(&mut state, &held, &json!({}));
        let all = format!("{reply}{state}");
        assert!(!all.contains("GEZDGNBV") && !all.contains("MFRGGZDF"), "{all}");
        let rows = &reply["root"]["children"][0]["children"];
        assert_eq!((&rows[0]["props"]["subtitle"], &rows[1]["props"]["title"]), (&json!("мы"), &json!("One-time code")));
    }

    #[test]
    fn used_entries_come_first() {
        let entries = |_| vec![("1".to_owned(), entry("otpauth://totp/A:a?secret=MFRGG")), ("2".to_owned(), entry("otpauth://totp/B:b?secret=MFRGG"))];
        let ids = |visits: &Value| items(entries(0), visits).into_iter().map(|item| item.id).collect::<String>();
        assert_eq!(ids(&json!({})), "12");
        let used = json!({mark(&entry("otpauth://totp/B:b?secret=GEZDG")): {"points": 1.0, "at": shared::now()}});
        assert_eq!(ids(&used), "21");
    }

    #[test]
    fn codes_may_have_a_space() {
        let six = |code: &str| six(&json!({"formValues": {"code": code}}));
        assert_eq!(six(" 123 456 ").as_deref(), Ok("123456"));
        for bad in ["", "12345", "1234567", "12345a", "１２３４５６"] {
            assert!(six(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn times_are_short() {
        let now = shared::now();
        assert_eq!([now + 50, now - 120, now - 7300, now - 200_000].map(ago), ["just now", "2 min ago", "2 h ago", "2 d ago"]);
        assert_eq!([odd(0), odd(1)], [String::new(), "1 entry could not be read. Check it in Ente Auth.".into()]);
    }
}
