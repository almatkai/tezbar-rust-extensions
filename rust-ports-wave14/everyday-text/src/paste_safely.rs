//! Paste Safely: asks before the clipboard goes into an app or website that is not trusted.
mod front;

use crate::shared;
use front::{app_id, host, App, Site};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "policy";
const LISTS: [&str; 2] = ["apps", "websites"];

/// A complete policy from whatever is saved. Without a usable one, every paste is confirmed.
fn policy(raw: &Value) -> Value {
    let lists = |mode: &str| {
        let list = |name: &str| {
            let mut entries: Vec<String> = vec![];
            shared::strings(&raw[mode][name]).iter().for_each(|entry| add(&mut entries, name, entry));
            entries
        };
        json!({"apps": list("apps"), "websites": list("websites")})
    };
    let mode = if raw["mode"] == "block" { "block" } else { "allow" };
    json!({"mode": mode, "allow": lists("allow"), "block": lists("block")})
}

fn add(entries: &mut Vec<String>, list: &str, raw: &str) {
    let entry = if list == "apps" { Some(app_id(raw)).filter(|id| !id.is_empty()) } else { host(raw) };
    if let Some(entry) = entry.filter(|entry| !entries.contains(entry)) {
        entries.push(entry);
    }
}

fn mode(policy: &Value) -> &'static str {
    if policy["mode"] == "block" { "block" } else { "allow" }
}

/// Whenever the app or the page is not known for certain, the answer is to ask.
fn should_confirm(policy: &Value, app: Option<&str>, site: &Site) -> bool {
    let Some(app) = app else { return true };
    let mode = mode(policy);
    let lists = &policy[mode];
    let listed = |list: &str, entry: &str| shared::strings(&lists[list]).iter().any(|e| e == entry);
    let app_listed = listed("apps", &app_id(app));
    if mode == "allow" {
        return !app_listed
            || match site {
                Site::None => false,
                Site::Known(host) => !listed("websites", host),
                Site::Unknown => true,
            };
    }
    app_listed
        || match site {
            Site::None => false,
            Site::Known(host) => listed("websites", host),
            Site::Unknown => !shared::strings(&lists["websites"]).is_empty(),
        }
}

async fn paste(ctx: &ExtensionContext) -> CoreResult {
    let text = shared::clipboard_text(ctx).await?;
    if text.trim().is_empty() {
        return Err("There is no text on the clipboard".into());
    }
    let rules = policy(&sdk::read_store(ctx, STORE).await.unwrap_or_default());
    let app = front::app().await;
    let site = match &app {
        Some(app) => front::site(app).await,
        None => Site::None,
    };
    if should_confirm(&rules, app.as_ref().map(|app| app.id.as_str()), &site) {
        let target = match (&app, &site) {
            (_, Site::Known(host)) => host.clone(),
            (Some(app), _) => app.name.clone(),
            _ => "an unknown app".into(),
        };
        let start: String = text.chars().take(2000).collect();
        let preview = shared::shorten(&ui::clean_line(&start, 8000), 180);
        let title = format!("Paste into {}?", ui::clean_line(&target, 100));
        if !shared::confirm(ctx, &title, &preview, "Paste").await? {
            return Ok(sdk::no_view("Nothing was pasted"));
        }
    }
    // The text that was checked, even if the clipboard has changed since.
    shared::paste(ctx, &text).await?;
    Ok(sdk::no_view("Pasted"))
}

fn picker(view: &mut ui::View, id: &str, title: &str, chosen: &[String], choices: &[String]) -> Value {
    let mut all = choices.to_vec();
    all.extend(chosen.iter().cloned());
    all.sort();
    all.dedup();
    let changed = view.callback("choose", id);
    ui::node(
        "Form.TagPicker",
        json!({"id": id, "title": title, "value": chosen, "actionId": changed}),
        shared::options("Form.TagPicker.Item", all.iter().map(|entry| (entry.as_str(), entry.as_str()))),
    )
}

fn form(state: &mut Value, typed: Option<&Value>) -> Value {
    let rules = state["policy"].clone();
    let mode = mode(&rules);
    let mut view = ui::View::default();
    let mut ids = vec![view.submit("Save", "save", Value::Null)];
    for (title, verb, modifiers, key) in [
        ("Add Current App", "add-app", &["cmd", "shift"][..], "a"),
        ("Add Current Website", "add-site", &["cmd", "shift"], "w"),
        ("Open Config File", "config", &["cmd"], "o"),
        ("Show Config File in Folder", "folder", &["cmd", "shift"], "o"),
    ] {
        ids.push(view.action(title, verb, Value::Null));
        shared::shortcut(&mut view, modifiers, key);
    }
    let modes = [("allow", "Ask everywhere except the lists below"), ("block", "Ask only for the lists below")];
    let changed = view.callback("mode", Value::Null);
    let choice = ui::node(
        "Form.Dropdown",
        json!({"id": "mode", "title": "When to Ask", "value": mode, "actionId": changed}),
        shared::options("Form.Dropdown.Item", modes.into_iter()),
    );
    let lists = LISTS.map(|list| shared::strings(&rules[mode][list]));
    let mut other_apps = shared::field("Form.TextField", "otherApps", "More Apps", "", if cfg!(windows) { "notepad.exe, code.exe" } else { "com.apple.Notes" });
    let mut other_sites = shared::field("Form.TextField", "otherWebsites", "More Websites", "", "example.com, mail.example.com");
    if let Some(typed) = typed {
        shared::replace_text(&mut other_apps, ui::text(typed, "otherApps"), "");
        shared::replace_text(&mut other_sites, ui::text(typed, "otherWebsites"), "");
    }
    let children = vec![
        choice,
        picker(&mut view, "apps", "Apps", &lists[0], &shared::strings(&state["running"])),
        other_apps,
        picker(&mut view, "websites", "Websites", &lists[1], &[]),
        other_sites,
        shared::description("", "Separate several entries with commas. Each choice above keeps its own lists. A website is matched by its exact host name."),
    ];
    view.finish(state, "Paste Safely", ui::node("Form", json!({"actionIds": ids}), children))
}

fn damaged(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let ids = [
        view.action("Open Config File", "config", Value::Null),
        view.action("Show Config File in Folder", "folder", Value::Null),
        view.action("Try Again", "again", Value::Null),
    ];
    let text = format!(
        "# The saved settings cannot be read\n\n{}\n\nCorrect the file or delete it to start again. Until then, every paste is confirmed.",
        ui::escape_markdown(reason)
    );
    view.finish(state, "Paste Safely", ui::node("Detail", json!({"markdown": text, "actionIds": ids}), vec![]))
}

async fn open(ctx: &ExtensionContext, state: &mut Value) -> Value {
    match sdk::read_store(ctx, STORE).await {
        Ok(saved) => {
            state["policy"] = policy(&saved);
            let running: Vec<String> = front::running().await.into_iter().map(|app| app_id(&app.id)).collect();
            state["running"] = json!(running);
            form(state, None)
        }
        Err(reason) => damaged(state, &reason),
    }
}

/// The app behind this window. macOS names it only while Tezbar is hidden.
async fn behind(ctx: &ExtensionContext) -> Result<App, String> {
    if !cfg!(target_os = "macos") {
        return front::app().await.ok_or_else(|| "No other open app was found".into());
    }
    shared::step_aside(ctx).await?;
    let app = front::app().await;
    shared::come_back(ctx).await;
    app.ok_or_else(|| "No other open app was found".into())
}

fn put(state: &mut Value, list: &str, entry: &str) {
    let mode = mode(&state["policy"]);
    let mut entries = shared::strings(&state["policy"][mode][list]);
    add(&mut entries, list, entry);
    state["policy"][mode][list] = json!(entries);
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, values: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "mode" => state["policy"]["mode"] = json!(if values["value"] == "block" { "block" } else { "allow" }),
        "choose" => {
            if let Some(list) = data.as_str().filter(|list| LISTS.contains(list)) {
                let mode = mode(&state["policy"]);
                state["policy"][mode][list] = json!(shared::strings(&values["value"]));
            }
        }
        "add-app" => {
            let app = behind(ctx).await?;
            put(state, "apps", &app.id);
            return Ok(shared::with_notice(form(state, None), &format!("{} added. Save to keep it.", app.name), true));
        }
        "add-site" => {
            let app = behind(ctx).await?;
            let Site::Known(site) = front::site(&app).await else {
                return Err(format!("No web page was found in {}", app.name));
            };
            put(state, "websites", &site);
            return Ok(shared::with_notice(form(state, None), &format!("{site} added. Save to keep it."), true));
        }
        "save" => {
            for (field, list) in [("otherApps", "apps"), ("otherWebsites", "websites")] {
                for entry in ui::text(values, field).split(',').filter(|entry| !entry.trim().is_empty()) {
                    if list == "websites" && host(entry).is_none() {
                        return Err(format!("“{}” is not a website", shared::shorten(entry.trim(), 60)));
                    }
                    put(state, list, entry);
                }
            }
            let saved = state["policy"].clone();
            sdk::update_store(ctx, STORE, move |store| {
                *store = saved;
                Ok(())
            })
            .await?;
            return Ok(shared::with_notice(form(state, Some(values)), "Settings saved", true));
        }
        "config" | "folder" => {
            let path = shared::store_path(ctx, STORE);
            if !path.exists() {
                sdk::update_store(ctx, STORE, |store| {
                    *store = policy(store);
                    Ok(())
                })
                .await?;
            }
            let path = path.to_string_lossy();
            return if verb == "config" { shared::open_path(ctx, &path).await } else { shared::reveal(ctx, &path).await };
        }
        _ => return Ok(open(ctx, state).await),
    }
    Ok(form(state, None))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "paste" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        shared::step_aside(ctx).await?;
        let result = paste(ctx).await;
        if result.is_err() {
            shared::come_back(ctx).await;
        }
        return result;
    }
    match op {
        "extension:run-command" => Ok(open(ctx, state).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, &verb, &data, &payload["formValues"], state).await,
            None => Ok(open(ctx, state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(host: &str) -> Site {
        Site::Known(host.into())
    }

    #[test]
    fn only_listed_places_are_trusted_in_allow_mode() {
        let rules = policy(&json!({"mode": "allow", "allow": {"apps": ["Chrome.exe"], "websites": ["https://www.a.dev/x"]}}));
        let ask = |app, site: Site| should_confirm(&rules, app, &site);
        assert!(!ask(Some("chrome.exe"), Site::None));
        assert!(!ask(Some("chrome.exe"), known("a.dev")));
        assert!(ask(Some("chrome.exe"), known("b.a.dev")));
        assert!(ask(Some("chrome.exe"), Site::Unknown));
        assert!(ask(Some("notes.exe"), Site::None));
        assert!(ask(None, Site::None));
    }

    #[test]
    fn only_listed_places_are_asked_about_in_block_mode() {
        let mut raw = json!({"mode": "block", "block": {"apps": ["bank.exe"], "websites": ["a.dev"]}});
        let rules = policy(&raw);
        let ask = |app, site: Site| should_confirm(&rules, app, &site);
        assert!(ask(Some("bank.exe"), Site::None));
        assert!(ask(Some("chrome.exe"), known("a.dev")));
        assert!(ask(Some("chrome.exe"), Site::Unknown));
        assert!(!ask(Some("chrome.exe"), known("b.dev")));
        assert!(ask(None, Site::None));
        raw["block"]["websites"] = json!([]);
        assert!(!should_confirm(&policy(&raw), Some("chrome.exe"), &Site::Unknown));
    }

    #[test]
    fn damaged_settings_ask_every_time() {
        for raw in [json!(null), json!([]), json!({"mode": 5}), json!({"allow": {"apps": "chrome.exe"}})] {
            let rules = policy(&raw);
            assert!(should_confirm(&rules, Some("chrome.exe"), &Site::None), "{raw}");
            assert_eq!(rules["mode"], "allow");
        }
    }
}
