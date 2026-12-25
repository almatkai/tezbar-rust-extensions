//! Dropbox: browse folders, search and download.
mod account;
mod files;

use crate::{
    play::put,
    shared::{self, Step},
};
use account::Trouble;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

const TITLE: &str = "Dropbox";

/// The address of a Dropbox page for a path, with every part encoded.
fn page_url(kind: &str, path: &str) -> Option<String> {
    let mut url = Url::parse("https://www.dropbox.com").ok()?;
    url.path_segments_mut().ok()?.push(kind).extend(path.split('/').filter(|part| !part.is_empty()));
    web::safe_link(url.as_str())
}

/// "1.4 MB", counted in steps of 1024 like the original.
fn size(bytes: &Value) -> String {
    let Some(bytes) = bytes.as_u64() else { return String::new() };
    let (mut value, mut unit) = (bytes as f64, "B");
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024.0 {
            break;
        }
        (value, unit) = (value / 1024.0, next);
    }
    let text = if unit == "B" { bytes.to_string() } else { format!("{value:.1}") };
    format!("{} {unit}", text.strip_suffix(".0").unwrap_or(&text))
}

fn account_action(view: &mut View, payload: &Value) -> Option<String> {
    (!account::has_token(payload)).then(|| view.action("Sign Out of Dropbox", "sign-out", Value::Null))
}

fn list(state: &mut Value, payload: &Value, listing: &files::Listing) -> Value {
    let screen = shared::top(state);
    let searching = !ui::text(&screen, "q").trim().is_empty();
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let leave = account_action(&mut view, payload);
    let rows: Vec<Value> = listing
        .entries
        .iter()
        .take(5000)
        .enumerate()
        .map(|(index, entry)| {
            let (name, id) = (ui::text(entry, "name"), ui::text(entry, "id"));
            let path = ui::text(entry, "path");
            let lower = ui::text(entry, "lower");
            let folder = entry["folder"] == true;
            let mut actions = vec![];
            let link = if folder {
                let target = if id.is_empty() { lower } else { id };
                actions.push(view.action("Open Directory", "push", json!({"v": "files", "folder": target, "name": path, "q": ""})));
                page_url("home", path).filter(|_| !path.is_empty())
            } else {
                web::safe_link(ui::text(entry, "preview")).or_else(|| page_url("preview", lower).filter(|_| !lower.is_empty()))
            };
            actions.extend(link.map(|link| view.action("Open in Browser", "open", link)));
            if !folder && !(id.is_empty() && lower.is_empty()) {
                let file = if id.is_empty() { lower } else { id };
                actions.push(view.action("Download", "download", json!({"file": file, "name": name})));
            }
            if !path.is_empty() {
                actions.push(view.action("Copy Path", "copy", path));
            }
            actions.push(refresh.clone());
            actions.extend(leave.clone());
            let notes = [shared::local(&entry["changed"], "%-d %b %Y"), size(&entry["size"])];
            let place = if searching { path } else { "" };
            let row = shared::row(&format!("d{index}"), name, place, &notes, &actions);
            shared::with_icon(row, if folder { "Folder" } else { "Document" })
        })
        .collect();
    if rows.is_empty() {
        let text = if searching { "Dropbox found nothing for this search." } else { "This folder is empty." };
        let actions: Vec<String> = [refresh].into_iter().chain(leave).collect();
        return shared::notice(state, view, "No files", text, &actions);
    }
    let folder = ui::text(&screen, "name");
    let heading = if searching { "Search Results" } else if folder.is_empty() { "/" } else { folder };
    let mut section = ui::section(heading, rows);
    let count = shared::count(listing.entries.len(), "item");
    section["props"]["subtitle"] = json!(if listing.more { format!("{count}, more below") } else { count });
    let props = json!({
        "searchBarPlaceholder": "Search all of Dropbox", "actionIds": [refresh],
        "pagination": {"hasMore": listing.more, "pageSize": 100},
    });
    shared::finish(state, view, TITLE, ui::node("List", props, vec![section]))
}

/// The screen when there is no usable sign-in.
fn sign_in(state: &mut Value, payload: &Value, reason: &str) -> Value {
    let mut view = View::default();
    let settings = view.action("Open Settings", "settings", Value::Null);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if account::has_token(payload) || account::app_key(payload).is_empty() {
        let text = format!(
            "{reason}\n\nIn the settings, enter an access token, or the app key of your own Dropbox app to sign in with a code. \
             You can create an app at dropbox.com/developers/apps with the permissions files.metadata.read and files.content.read."
        );
        let page = view.action("Open Dropbox App Console", "open", "https://www.dropbox.com/developers/apps");
        return shared::notice(state, view, "Connect Dropbox", &text, &[settings, page, refresh]);
    }
    let begin = view.action("Sign In to Dropbox", "sign-in", Value::Null);
    let text = format!("{reason}\n\nDropbox opens in the browser and shows a code. Copy it and come back to enter it here.");
    shared::notice(state, view, "Connect Dropbox", &text, &[begin, settings, refresh])
}

fn code_form(state: &mut Value, wrong: Option<&str>) -> Value {
    let mut view = View::default();
    let actions = [view.submit("Finish Sign-In", "code", Value::Null), view.action("Open Dropbox Again", "sign-in", Value::Null)];
    let mut field = json!({"id": "code", "title": "Code", "placeholder": "The code that Dropbox shows"});
    if let Some(wrong) = wrong {
        put(&mut field, "error", wrong);
    }
    let children = vec![
        ui::node("Form.Description", json!({"text": "Allow access in the browser, then paste the code here."}), vec![]),
        ui::node("Form.PasswordField", field, vec![]),
    ];
    let root = ui::node("Form", json!({"actionIds": actions, "focusedFieldId": "code"}), children);
    shared::finish(state, view, "Sign In to Dropbox", root)
}

fn download_folder(payload: &Value) -> Result<PathBuf, String> {
    let chosen = ui::text(&payload["preferences"], "download_directory").trim();
    if chosen.is_empty() {
        return Err("Choose a download directory in the settings first".into());
    }
    let folder = match chosen.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            crate::browsers::home().ok_or("The home folder could not be found")?.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(chosen),
    };
    if folder.is_absolute() && folder.is_dir() { Ok(folder) } else { Err("The download directory from the settings does not exist".into()) }
}

/// Puts the code form on the stack, or draws it again.
fn show_code_form(state: &mut Value) -> Value {
    if shared::top(state)["v"] != "code" {
        if let Some(nav) = state["nav"].as_array_mut() {
            nav.push(json!({"v": "code"}));
        }
    }
    code_form(state, None)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<Option<Value>, String> {
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(None) };
    match verb.as_str() {
        "sign-in" => {
            let (verifier, address) = account::begin(&account::app_key(payload))?;
            ui::open_url(ctx, &address).await?;
            put(state, "verifier", verifier);
            Ok(Some(show_code_form(state)))
        }
        "code" => {
            let code = ui::text(&payload["formValues"], "code").trim().to_owned();
            let verifier = ui::text(state, "verifier").to_owned();
            if code.is_empty() || code.len() > 500 {
                return Ok(Some(code_form(state, Some("Paste the code from Dropbox"))));
            }
            match account::complete(ctx, &account::app_key(payload), &verifier, &code).await {
                Ok(warning) => {
                    *state = json!({"nav": [start()], "notice": warning});
                    Ok(None)
                }
                Err(Trouble::SignIn(reason) | Trouble::Other(reason)) => Ok(Some(code_form(state, Some(&reason)))),
            }
        }
        "sign-out" => {
            if !shared::confirm(ctx, "Sign out of Dropbox?", "The saved sign-in is removed from this computer.", "Sign Out").await? {
                return Ok(Some(tezbar_extension_sdk::unchanged()));
            }
            account::sign_out(ctx).await?;
            *state = json!({"nav": [start()]});
            Ok(None)
        }
        "download" => {
            let folder = match download_folder(payload) {
                Ok(folder) => folder,
                Err(reason) => return Err(reason),
            };
            match files::download(ctx, payload, ui::text(&data, "file"), ui::text(&data, "name"), &folder).await {
                Ok(path) => Ok(Some(downloaded(state, &path.to_string_lossy()))),
                Err(Trouble::SignIn(reason) | Trouble::Other(reason)) => Err(reason),
            }
        }
        "reveal" => {
            let shown = ctx.host("host.shell.reveal", json!({"path": data})).await?;
            ui::checked(shown, "The folder could not be opened").map(|_| Some(tezbar_extension_sdk::unchanged()))
        }
        _ => Ok(None),
    }
}

fn downloaded(state: &mut Value, path: &str) -> Value {
    if let Some(nav) = state["nav"].as_array_mut() {
        nav.push(json!({"v": "saved", "path": path}));
    }
    let reply = saved(state);
    shared::with_notice(reply, "Downloaded", true)
}

fn saved(state: &mut Value) -> Value {
    let screen = shared::top(state);
    let path = ui::text(&screen, "path");
    let mut view = View::default();
    let actions = [
        view.action("Show in Folder", "reveal", path),
        view.action("Copy File Path", "copy", path),
        view.action("Back to Files", "back", Value::Null),
    ];
    let root = shared::detail("# Downloaded", &actions, shared::labels("Detail", &[("File", path.to_owned())]));
    shared::finish(state, view, TITLE, root)
}

fn start() -> Value {
    json!({"v": "files", "folder": "", "name": "", "q": ""})
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, start()).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(fresh) => fresh,
        Step::Other => match act(ctx, payload, state).await? {
            Some(reply) => return Ok(reply),
            None => true,
        },
    };
    let screen = shared::top(state);
    match ui::text(&screen, "v") {
        "code" => return Ok(code_form(state, None)),
        "saved" => return Ok(saved(state)),
        _ => {}
    }
    let pages = shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 200) as u64;
    let found = files::list(ctx, payload, ui::text(&screen, "folder"), ui::text(&screen, "q"), pages, fresh).await;
    let notice = ui::text(state, "notice").to_owned();
    put(state, "notice", Value::Null);
    let reply = match found {
        Ok(listing) => list(state, payload, &listing),
        Err(Trouble::SignIn(reason)) => sign_in(state, payload, &reason),
        Err(Trouble::Other(reason)) => shared::failed(state, TITLE, &reason),
    };
    Ok(if notice.is_empty() { reply } else { shared::with_notice(reply, &notice, false) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_addresses_are_encoded() {
        assert_eq!(page_url("home", "/Фото/a #1?.txt").unwrap(), "https://www.dropbox.com/home/%D0%A4%D0%BE%D1%82%D0%BE/a%20%231%3F.txt");
        assert_eq!(page_url("home", "").unwrap(), "https://www.dropbox.com/home");
    }

    #[test]
    fn sizes() {
        for (bytes, text) in [(0u64, "0 B"), (1023, "1023 B"), (1024, "1 KB"), (1_500_000, "1.4 MB"), (u64::MAX, "16777216 TB")] {
            assert_eq!(size(&json!(bytes)), text);
        }
        assert_eq!(size(&Value::Null), "");
    }
}
