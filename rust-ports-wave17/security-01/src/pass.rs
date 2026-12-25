//! Pass: finds an entry of the password store in the home folder and copies or pastes its lines.
//!
//! `pass` itself only hands the file to GnuPG, so GnuPG is asked directly. That also works on
//! Windows, where the `pass` script does not run. One-time codes are calculated here.
use crate::{
    shared::{self, pop, push, Step},
    tools,
    vault::{self, Store},
};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://www.passwordstore.org";
const SHOWN: usize = 100;

fn store(payload: &Value) -> Result<Store, String> {
    let root = tools::home().ok_or("Your home folder could not be found")?.join(".password-store");
    let custom = shared::preference(payload, "customBrewPath");
    let mut folders = vec![];
    if !custom.is_empty() {
        let path = tools::expanded(&custom);
        // The setting may name the folder or a program in it, as `which brew` prints it.
        let parent = path.parent().map(PathBuf::from).filter(|_| path.is_file());
        folders.push(parent.unwrap_or(path));
    }
    Ok(Store { root, folders, passphrase: String::new() })
}

/// The rows of a list of entries: those that fit the search, at most `SHOWN`.
pub fn found<'a>(names: &'a [String], query: &str) -> Vec<&'a String> {
    names.iter().filter(|name| shared::matches(query, &[name])).take(SHOWN).collect()
}

pub fn heading(names: &[String], query: &str, shown: usize) -> String {
    let all = names.iter().filter(|name| shared::matches(query, &[name])).count();
    if all > shown { format!("{shown} of {all} entries") } else { shared::count(all, "entry").replace("entrys", "entries") }
}

async fn draw_list(store: &Store, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    if !store.root.is_dir() {
        let actions = [view.action("Open the pass Website", "open", SITE), view.action("Refresh", "refresh", Value::Null)];
        let text = "There is no folder .password-store in your home folder. Set up pass first, then refresh.";
        return shared::notice(state, view, "No password store", text, &actions, None);
    }
    let names = match store.names().await {
        Ok(names) => names,
        Err(reason) => return shared::failed(state, "The password store could not be read", &reason),
    };
    let again = view.action("Refresh", "refresh", Value::Null);
    let query = shared::query(state);
    let shown = found(&names, &query);
    if shown.is_empty() {
        let text = if names.is_empty() { "Your password store is empty." } else { "No entry fits your search." };
        return shared::notice(state, view, "No entries", text, &[again], None);
    }
    let mut rows = vec![];
    for name in &shown {
        let (folder, title) = name.rsplit_once('/').unwrap_or(("", name));
        let actions = [view.action("Open Entry", "entry", name.as_str()), view.action("Copy Name", "copy", name.as_str()), again.clone()];
        rows.push(shared::row(name, title, folder, "🔐", &[], &actions));
    }
    let section = ui::section(&heading(&names, &query, shown.len()), rows);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your passwords"}), vec![section]);
    shared::finish(state, view, "Pass", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(op, "extension:run-command" | "extension:dispose-session") {
        vault::close(payload);
    }
    let store = store(payload)?;
    let mut fresh = false;
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(verb, data) => match verb.as_str() {
            "entry" => {
                push(state, json!({"entry": data}));
                fresh = true;
            }
            "toggle" => vault::toggle(state, &data),
            "copy-line" | "paste-line" => {
                let paste = verb == "paste-line";
                vault::output(ctx, payload, &data, paste).await?;
                return Ok(ui::hud(if paste { "Pasted" } else { "Copied" }));
            }
            _ => return Ok(sdk::unchanged()),
        },
    }
    if shared::top(state)["entry"].is_string() {
        if store.program("gpg").is_none() {
            pop(state);
            return Err("GnuPG is missing. Install it, or enter its folder as Homebrew Path in the extension settings.".into());
        }
        let paste_first = shared::preference(payload, "defaultAction") != "copy";
        return Ok(vault::screen(&store, payload, state, fresh, (paste_first, false)).await);
    }
    vault::close(payload);
    Ok(draw_list(&store, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_is_cut_and_says_so() {
        let names: Vec<String> = (0..150).map(|n| format!("Почта/{n}")).collect();
        assert_eq!(found(&names, "").len(), 100);
        assert_eq!(heading(&names, "", 100), "100 of 150 entries");
        assert_eq!(heading(&names, "почта 149", 1), "1 entry");
        assert_eq!(heading(&names, "149", 0), "0 of 1 entries");
        assert_eq!(heading(&names[..2], "", 2), "2 entries");
    }
}
