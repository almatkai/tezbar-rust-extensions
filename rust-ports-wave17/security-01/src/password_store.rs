//! Password Store: finds, opens and manages the entries of a `pass` store in any folder.
//!
//! Entries are read with GnuPG directly. Changes go through the `pass` program, because it also
//! chooses the keys to encrypt for and records the change in git.
use crate::{
    pass::{found, heading},
    shared::{self, entered, field, pop, push, Step},
    tools,
    vault::{self, Kind, Store},
};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LAST: &str = "last";
/// The entry used in the last two minutes is on top, because its code is often needed next.
const RECENT: i64 = 120;

fn store(payload: &Value) -> Store {
    let folder = shared::preference(payload, "PASSWORDS_PATH");
    let folder = if folder.is_empty() { "~/.password-store" } else { &folder };
    let extra = shared::preference(payload, "ADDITIONAL_PATH");
    // The setting separates folders with a colon, which is part of a Windows path.
    let parts: Vec<PathBuf> = if cfg!(windows) { extra.split(';').map(tools::expanded).collect() } else { extra.split(':').map(tools::expanded).collect() };
    Store {
        root: tools::expanded(folder),
        folders: parts.into_iter().filter(|path| path.is_absolute()).collect(),
        passphrase: ui::text(&payload["preferences"], "GPG_KEY").to_owned(),
    }
}

// ---- The entry used last ----

/// Its name, and whether its password was used.
async fn last(ctx: &ExtensionContext) -> Option<(String, bool)> {
    let kept = sdk::read_store(ctx, LAST).await.ok()?;
    let age = shared::now().checked_sub(shared::int(&kept["at"])?)?;
    (0..RECENT).contains(&age).then(|| (ui::text(&kept, "name").to_owned(), kept["password"] == true))
}

/// A failure only changes the order of the list.
async fn remember(ctx: &ExtensionContext, name: &str, kind: Kind) {
    let kept = json!({"name": name, "password": kind == Kind::Password, "at": shared::now()});
    let _ = sdk::update_store(ctx, LAST, move |store| {
        *store = kept;
        Ok(())
    })
    .await;
}

// ---- Changes ----

async fn pass(store: &Store, args: &[&str], input: String) -> Result<(), String> {
    let program = store.program("pass").ok_or(
        "The pass program is missing. Tezbar can open entries without it, but needs it for changes. If it is in an unusual folder, enter that in the extension settings.",
    )?;
    let output = tools::run(&program, args, store.setup(input), vault::LIMIT).await?;
    // The output may have the new password in it, so only the error channel is quoted.
    let told = tools::Output { stdout: String::new(), ..output };
    if told.ok { Ok(()) } else { Err(format!("pass reported a problem: {}", told.reason("no reason was given"))) }
}

fn exists(store: &Store, name: &str) -> bool {
    store.root.join(format!("{name}.gpg")).exists()
}

/// Asks before an entry is replaced; `pass` would do it without a question here.
async fn may_replace(ctx: &ExtensionContext, store: &Store, name: &str) -> Result<bool, String> {
    if !exists(store, name) {
        return Ok(true);
    }
    let title = format!("Replace “{}”?", shared::clip(name, 80));
    shared::confirm(ctx, &title, "There is already an entry with this path. Its password and other lines will be overwritten.", "Replace").await
}

/// Does what a form or an action asks for. `None` when the user said no.
async fn apply(ctx: &ExtensionContext, store: &Store, payload: &Value, verb: &str, data: &Value) -> Result<Option<&'static str>, String> {
    let old = data.as_str().unwrap_or_default();
    match verb {
        "save-new" => {
            let name = vault::name(&entered(payload, "path"))?;
            if !may_replace(ctx, store, &name).await? {
                return Ok(None);
            }
            pass(store, &["generate", "--", &name], String::new()).await?;
            Ok(Some("Password created"))
        }
        "save-text" => {
            let name = vault::name(&entered(payload, "path"))?;
            let password = ui::text(&payload["formValues"], "password");
            if password.is_empty() || password.len() > 10_000 || password.contains(['\n', '\r', '\0']) {
                return Err("Enter a password of one line".into());
            }
            if !may_replace(ctx, store, &name).await? {
                return Ok(None);
            }
            let more = entered(payload, "metadata");
            let text = if more.is_empty() { format!("{password}\n") } else { format!("{password}\n{more}\n") };
            pass(store, &["insert", "--multiline", "--", &name], text).await?;
            Ok(Some("Password saved"))
        }
        "save-name" => {
            let new = vault::name(&entered(payload, "path"))?;
            if new == old {
                return Err("Enter a different path".into());
            }
            // On a disk that ignores case, "Mail" is the same file as "mail".
            if exists(store, &new) && new.to_lowercase() != old.to_lowercase() {
                return Err("There is already an entry with this path".into());
            }
            pass(store, &["mv", "--", &vault::name(old)?, &new], String::new()).await?;
            Ok(Some("Entry renamed"))
        }
        _ => {
            let title = format!("Delete “{}”?", shared::clip(old, 80));
            if !shared::confirm(ctx, &title, "The password and all other lines of this entry will be deleted.", "Delete").await? {
                return Ok(None);
            }
            pass(store, &["rm", "--force", "--", &vault::name(old)?], String::new()).await?;
            Ok(Some("Entry deleted"))
        }
    }
}

// ---- Screens ----

fn draw_form(state: &mut Value, screen: &Value) -> Value {
    let mut view = ui::View::default();
    let old = ui::text(screen, "name");
    let folder = old.rsplit_once('/').map(|(folder, _)| format!("{folder}/")).unwrap_or_default();
    let (title, submit, fields) = match ui::text(screen, "form") {
        "new" => {
            let note = shared::remark("Password", "pass makes a random password with its own settings, usually 25 characters.");
            ("Generate Password", view.submit("Generate Password", "save-new", Value::Null), vec![field("TextField", "path", "Path", &folder, "Work/mail"), note])
        }
        "text" => {
            let fields = vec![
                field("TextField", "path", "Path", &folder, "Work/mail"),
                field("PasswordField", "password", "Password", "", ""),
                field("TextArea", "metadata", "Other Lines", "", "login: me@example.com"),
            ];
            ("Insert Password", view.submit("Save Password", "save-text", Value::Null), fields)
        }
        _ => ("Rename Entry", view.submit("Rename Entry", "save-name", old), vec![field("TextField", "path", "New Path", old, "")]),
    };
    shared::finish(state, view, title, shared::form(&[submit], fields))
}

async fn draw_list(ctx: &ExtensionContext, store: &Store, state: &mut Value) -> Value {
    if !store.root.is_dir() {
        return shared::failed(state, "No password store", "The folder from the extension settings does not exist. Correct it, or set up pass first.");
    }
    let names = match store.names().await {
        Ok(names) => names,
        Err(reason) => return shared::failed(state, "The password store could not be read", &reason),
    };
    let mut view = ui::View::default();
    let again = view.action("Refresh", "refresh", Value::Null);
    let query = shared::query(state);
    let mut shown = found(&names, &query);
    if shown.is_empty() {
        let actions = [view.action("Generate Password", "form", json!({"form": "new"})), view.action("Insert Password", "form", json!({"form": "text"})), again];
        let text = if names.is_empty() { "Your password store is empty." } else { "No entry fits your search." };
        return shared::notice(state, view, "No entries", text, &actions, None);
    }
    if let Some((last, _)) = last(ctx).await {
        shown.sort_by_key(|name| **name != last);
    }
    let mut rows = vec![];
    for name in &shown {
        let (folder, title) = name.rsplit_once('/').unwrap_or(("", name));
        let form = |form: &str| json!({"form": form, "name": name});
        let actions = [
            view.action("Open Entry", "entry", name.as_str()),
            view.action("Generate Password", "form", form("new")),
            view.action("Insert Password", "form", form("text")),
            view.action("Rename Entry", "form", form("rename")),
            view.action("Delete Entry", "delete", name.as_str()),
            again.clone(),
        ];
        rows.push(shared::row(name, title, folder, "🔐", &[], &actions));
    }
    let section = ui::section(&heading(&names, &query, shown.len()), rows);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your passwords"}), vec![section]);
    shared::finish(state, view, "Password Store", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(op, "extension:run-command" | "extension:dispose-session") {
        vault::close(payload);
    }
    let store = store(payload);
    let (mut fresh, mut done) = (false, "");
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(verb, data) => match verb.as_str() {
            "entry" => {
                push(state, json!({"entry": data}));
                fresh = true;
            }
            "form" => push(state, data),
            "toggle" => vault::toggle(state, &data),
            "copy-line" | "paste-line" => {
                let paste = verb == "paste-line";
                let kind = vault::output(ctx, payload, &data, paste).await?;
                remember(ctx, ui::text(&shared::top(state), "entry"), kind).await;
                return Ok(ui::hud(if paste { "Pasted" } else { "Copied" }));
            }
            "save-new" | "save-text" | "save-name" | "delete" => match apply(ctx, &store, payload, &verb, &data).await? {
                Some(said) => {
                    pop(state);
                    done = said;
                }
                None => return Ok(sdk::unchanged()),
            },
            _ => return Ok(sdk::unchanged()),
        },
    }
    let screen = shared::top(state);
    if screen["form"].is_string() {
        return Ok(draw_form(state, &screen));
    }
    if let Some(name) = screen["entry"].as_str() {
        // After the password the code is usually next.
        let code_first = last(ctx).await.is_some_and(|(last, password)| last == name && password);
        return Ok(vault::screen(&store, payload, state, fresh, (false, code_first)).await);
    }
    vault::close(payload);
    let reply = draw_list(ctx, &store, state).await;
    Ok(if done.is_empty() { reply } else { shared::say(reply, done) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_name_the_folders() {
        let list = std::env::join_paths(["/opt/a", "/opt/b c"]).unwrap();
        let store = store(&json!({"preferences": {"PASSWORDS_PATH": "/data/store/", "ADDITIONAL_PATH": list.to_string_lossy(), "GPG_KEY": " with space "}}));
        assert_eq!(store.root, PathBuf::from("/data/store/"));
        assert_eq!(store.passphrase, " with space ");
        if cfg!(unix) {
            assert_eq!(store.folders, [PathBuf::from("/opt/a"), PathBuf::from("/opt/b c")]);
        }
    }

    #[test]
    fn a_relative_folder_is_not_searched() {
        assert!(store(&json!({"preferences": {"ADDITIONAL_PATH": "bin"}})).folders.is_empty());
    }
}
