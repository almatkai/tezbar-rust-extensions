//! Aegis Authenticator: the one-time codes of an exported vault.
//!
//! The opened vault stays in the memory of this process until its page is closed. Pages, their
//! state and their actions know the codes of the moment and the ids of entries, never a secret.
mod vault;

use crate::kit::{self, list, note, steady, tag, text, After, App, Call, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Mutex, MutexGuard},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use vault::{Entry, Kind, Problem, Vault};

const STORE: &str = "aegis";
const LARGEST: u64 = 64 * 1024 * 1024;
const SHOWN: usize = 300;
/// The list is sent again every second, so its pictures have to stay small together.
const PICTURES: usize = 600_000;

fn held() -> MutexGuard<'static, BTreeMap<String, Vault>> {
    static ALL: Mutex<BTreeMap<String, Vault>> = Mutex::new(BTreeMap::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

fn plain(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Leaves out the names from the settings and puts the rest in order.
fn arrange(mut entries: Vec<Entry>, excluded: &str, used: Option<&Value>) -> Vec<Entry> {
    let excluded: Vec<String> = excluded.split(',').map(plain).filter(|name| !name.is_empty()).collect();
    entries.retain(|entry| !excluded.contains(&plain(&entry.name)));
    entries.sort_by_cached_key(|entry| plain(&entry.name));
    if let Some(used) = used {
        entries.sort_by_key(|entry| std::cmp::Reverse(used[&entry.id].as_i64().unwrap_or_default()));
    }
    entries
}

fn read(path: &str, password: &str) -> Result<Vault, Fault> {
    let missing = |why: &str| Fault::setup("Export Not Found", format!("{why} Choose the file with your Aegis export in the settings."));
    if path.trim().is_empty() {
        return Err(missing("No file is set."));
    }
    let about = std::fs::metadata(Path::new(path)).map_err(|_| missing("The file from the settings cannot be opened."))?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(missing("The path from the settings is a folder, or a file that is far too large."));
    }
    let file = std::fs::read(path).map_err(|_| missing("The file from the settings cannot be read."))?;
    vault::open(&file, password).map_err(|problem| match problem {
        Problem::NotAegis => Fault::setup("Not an Aegis Export", "The file from the settings is not an Aegis vault. In Aegis, open Settings, then Import & Export, and export in the Aegis format (.json)."),
        Problem::Password => Fault::setup("Wrong Password", "This password does not open the vault. Check the Aegis password in the settings. Exports can have a password of their own."),
        Problem::NoPassword => Fault::setup("No Password in This File", "This vault cannot be opened with a password. Set one in Aegis and export again."),
        Problem::TooCostly => Fault::titled("File Refused", "Opening this file would take far more memory or time than Aegis ever asks for. It may have been changed. Export it again."),
        Problem::Damaged => Fault::titled("File Damaged", "Parts of this vault are missing or were changed. Export it again."),
    })
}

fn dot(color: &str) -> &'static str {
    match color {
        "black" => "⚫",
        "green" => "🟢",
        "orange" => "🟠",
        "purple" => "🟣",
        "red" => "🔴",
        _ => "🔵",
    }
}

fn rows(view: &mut View, vault: &Vault, preferences: &Value, time: i64) -> Vec<Value> {
    let paste_first = preferences["primaryActionIsCopy"] == false;
    let mut room = PICTURES;
    let row = |entry: &Entry| {
        let mut actions = vec![steady(view, "Copy OTP", "copy-code", &entry.id), steady(view, "Output OTP", "paste-code", &entry.id)];
        if paste_first {
            actions.reverse();
        }
        let icon = match entry.icon.as_ref().filter(|icon| icon.len() <= room) {
            Some(icon) => {
                room -= icon.len();
                json!({"source": icon})
            }
            None => json!(dot(text(preferences, "fallbackIconColor"))),
        };
        let about = match (&entry.kind, entry.left(time)) {
            (Kind::Counter { counter }, _) => format!("Counter {counter}"),
            (_, left) => left.map(|left| format!("{left} s")).unwrap_or_default(),
        };
        let (name, issuer) = (entry.name.as_str(), entry.issuer.as_str());
        let row = Row {
            id: &entry.id,
            title: if name.is_empty() { issuer } else { name },
            subtitle: if plain(name) == plain(issuer) || name.is_empty() { "" } else { issuer },
            icon,
            accessories: vec![tag(entry.code(time).unwrap_or_else(|| "No code".into()), "blue"), note(about)],
            keywords: vec![issuer.to_owned()],
            actions,
        };
        row.build()
    };
    vault.entries.iter().take(SHOWN).map(row).collect()
}

struct Codes;

impl App for Codes {
    fn home(&self, _: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, _: &mut Value) -> Result<(), Fault> {
        let preferences = call.preferences();
        let (path, password) = (text(preferences, "aegisDbPath").to_owned(), text(preferences, "aegisPassword").to_owned());
        held().remove(call.session());
        let mut vault = kit::blocking(move || Ok(read(&path, &password))).await??;
        let store = sdk::read_store(call.ctx, STORE).await?;
        let used = (preferences["recentlyUsedOrder"] == true).then_some(&store["used"]);
        vault.entries = arrange(vault.entries, text(preferences, "excludeNames"), used);
        held().insert(call.session().to_owned(), vault);
        Ok(())
    }

    /// Every second: the codes and the time that is left.
    async fn tick(&self, call: Call<'_>, _: &mut Value) -> Result<bool, Fault> {
        Ok(held().contains_key(call.session()))
    }

    fn draw(&self, call: Call, _: &Value, view: &mut View) -> Page {
        let all = held();
        let vault = all.get(call.session());
        let (count, skipped) = vault.map(|vault| (vault.entries.len(), vault.skipped)).unwrap_or_default();
        if count == 0 {
            let ids = [view.action("Open Settings", "settings", Value::Null), kit::refresh(view)];
            let hint = if skipped > 0 { "The entries of this vault are of kinds that Tezbar cannot show." } else { "Add services in Aegis, export the vault again, and check the names to exclude in the settings." };
            return Page::new("Search Token", list(vec![ui::empty("List.EmptyView", "No Codes to Show", hint, &ids)], json!({})));
        }
        let rows = vault.map(|vault| rows(view, vault, call.preferences(), kit::now().div_euclid(1000))).unwrap_or_default();
        let mut notes = vec![];
        if count > SHOWN {
            notes.push(format!("{SHOWN} of {count} entries"));
        }
        if skipped > 0 {
            notes.push(format!("{} cannot be shown", if skipped == 1 { "1 entry".into() } else { format!("{skipped} entries") }));
        }
        let rows = if notes.is_empty() { rows } else { vec![ui::section(&notes.join(" · "), rows)] };
        Page::new("Search Token", list(rows, json!({"searchBarPlaceholder": "Search by name or issuer"})))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, _: &mut Value) -> Result<After, Fault> {
        if !matches!(verb, "copy-code" | "paste-code") {
            return Ok(After::Stay);
        }
        let id = data.as_str().unwrap_or_default().to_owned();
        let code = held().get(call.session()).and_then(|vault| vault.entries.iter().find(|entry| entry.id == id)?.code(kit::now().div_euclid(1000)));
        // After a restart of the extension the vault has to be opened again.
        let Some(code) = code else { return Ok(After::Reload) };
        let done = if verb == "copy-code" {
            kit::copy(call.ctx, &code).await?;
            "Code copied"
        } else {
            kit::paste(call.ctx, &code).await?;
            "Code entered"
        };
        if call.preferences()["recentlyUsedOrder"] == true {
            kit::change(call.ctx, STORE, move |store| {
                if !store["used"].is_object() {
                    store["used"] = json!({});
                }
                store["used"][id] = json!(kit::now());
                Ok(())
            })
            .await?;
        }
        Ok(After::Hud(done))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        held().remove(text(payload, "sessionId"));
        return Ok(sdk::unchanged());
    }
    kit::serve(&Codes, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Vault {
        let entry = |id: &str, name: &str, issuer: &str| json!({"type": "totp", "uuid": id, "name": name, "issuer": issuer, "info": {"secret": "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "algo": "SHA1", "digits": 8, "period": 30}});
        let file = json!({"header": {"slots": null}, "db": {"entries": [entry("1", "beta", "Beta"), entry("2", "Альфа", "X"), entry("3", "Alpha", "Y")]}});
        vault::open(file.to_string().as_bytes(), "").ok().unwrap()
    }

    #[test]
    fn entries_are_ordered_and_left_out() {
        let ids = |excluded: &str, used: Option<Value>| arrange(vault().entries, excluded, used.as_ref()).into_iter().map(|e| e.id).collect::<String>();
        assert_eq!(ids("", None), "312");
        assert_eq!(ids(" BETA , ,none", None), "32");
        assert_eq!(ids("", Some(json!({"2": 5, "1": 9}))), "123");
        assert_eq!(ids("", Some(Value::Null)), "312");
    }

    #[test]
    fn rows_have_codes_but_no_secrets() {
        let mut view = View::default();
        let preferences = json!({"primaryActionIsCopy": false, "fallbackIconColor": "red"});
        let rows = rows(&mut view, &vault(), &preferences, 59);
        assert_eq!(rows[0]["props"]["accessories"], json!([{"tag": {"value": "94287082", "color": "blue"}}, {"text": "1 s"}]));
        assert_eq!((&rows[0]["props"]["subtitle"], &rows[1]["props"]["subtitle"], &rows[0]["props"]["icon"]), (&json!(""), &json!("X"), &json!("🔴")));
        assert_eq!(rows[0]["props"]["actionIds"], json!(["paste-code:1", "copy-code:1"]));
        let all = format!("{rows:?}{:?}{:?}", view.actions, view.routes);
        assert!(!all.contains("GEZDGNBV"));
    }
}
