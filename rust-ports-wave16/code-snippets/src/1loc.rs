//! 1 LOC: the JavaScript one-liners of the public phuocng/1loc repository. One download holds all
//! of them, so the list and the code are there at once and work offline for a day.
use crate::shared;
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::{
    io::Read,
    time::{SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const ARCHIVE: &str = "https://api.github.com/repos/phuocng/1loc/tarball/master";
const PAGE: &str = "https://github.com/phuocng/1loc/blob/master/contents/";
const TOKEN_HELP: &str = "https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens";
const DAY: u64 = 24 * 60 * 60;
/// Far above the real size; stops an archive that never ends.
const UNPACKED: u64 = 30 * 1024 * 1024;
const LARGEST_FILE: u64 = 64 * 1024;
const MOST: usize = 1000;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// A value of the front matter, without YAML quotes.
fn unquote(value: &str) -> String {
    let value = value.trim();
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    let inner = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
    inner.map_or_else(|| value.to_owned(), |v| v.replace("\\\"", "\""))
}

/// `name` is the file name without its extension.
fn snippet(name: &str, text: &str) -> Value {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let parts = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---"));
    let (head, body) = parts.unwrap_or(("", &text));
    let field = |key: &str| head.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':')).map(unquote);
    let title = field("title").filter(|title| !title.is_empty()).unwrap_or_else(|| {
        let words = name.replace('-', " ");
        let mut chars = words.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
    });
    json!({"name": name, "title": title, "category": field("category").unwrap_or_default(), "body": body.trim()})
}

/// The first code block in this language. The example blocks come after it.
fn code(body: &str, language: &str) -> Option<String> {
    let mut lines = body.lines();
    lines.find(|line| line.strip_prefix("```").is_some_and(|info| info.split_whitespace().next() == Some(language)))?;
    let code: Vec<&str> = lines.take_while(|line| !line.starts_with("```")).collect();
    Some(code.join("\n")).filter(|code| !code.trim().is_empty())
}

fn unpack(archive: &[u8]) -> Result<Vec<Value>, String> {
    let broken = |_| "GitHub's download could not be read".to_owned();
    let mut found = vec![];
    let mut archive = tar::Archive::new(GzDecoder::new(archive).take(UNPACKED));
    for entry in archive.entries().map_err(broken)? {
        let mut entry = entry.map_err(broken)?;
        let path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        // <repository>/contents/<name>.mdx
        let parts: Vec<&str> = path.split('/').collect();
        let [_, "contents", file] = parts[..] else { continue };
        let Some(name) = file.strip_suffix(".mdx").filter(|name| !name.starts_with('_')) else { continue };
        if entry.size() > LARGEST_FILE || found.len() >= MOST {
            continue;
        }
        let mut bytes = vec![];
        entry.read_to_end(&mut bytes).map_err(broken)?;
        found.push(snippet(name, &String::from_utf8_lossy(&bytes)));
    }
    if found.is_empty() {
        return Err("GitHub's download has no snippets".into());
    }
    found.sort_by_key(|snippet| ui::text(snippet, "title").to_lowercase());
    Ok(found)
}

async fn download(token: &str) -> Result<Vec<Value>, String> {
    let token = token.trim();
    if !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("The GitHub token has characters that a token cannot have. Check it in the extension settings.".into());
    }
    let mut request = Request::get(ARCHIVE).header("Accept", "application/vnd.github+json").timeout(25).follow();
    if !token.is_empty() {
        request = request.header("Authorization", format!("token {token}"));
    }
    let reply = request.send().await?;
    let reply = match reply.status {
        401 => return Err("GitHub rejected the personal access token. Check it in the extension settings.".into()),
        403 | 429 => return Err("GitHub's request limit is reached, or the token may not read public repositories. Try again later or check the token.".into()),
        _ => reply.success()?,
    };
    tokio::task::spawn_blocking(move || unpack(&reply.body)).await.map_err(|_| "GitHub's download could not be read")?
}

fn failed(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = [
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
        view.action("How to Create a Token", "open", TOKEN_HELP),
    ];
    let children = vec![ui::empty("List.EmptyView", "Could not load the snippets", reason, &actions)];
    shared::finish(view, state, "1 LOC", ui::node("List", json!({"actionIds": actions}), children))
}

fn list(state: &mut Value, snippets: &[Value]) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh Snippets", "refresh", Value::Null);
    let row = |snippet: &Value| {
        let (name, title, body) = (ui::text(snippet, "name"), ui::text(snippet, "title"), ui::text(snippet, "body"));
        let mut actions = vec![];
        for (label, language) in [("JavaScript", "js"), ("TypeScript", "ts")] {
            if let Some(code) = code(body, language) {
                actions.push(view.action(&format!("Copy {label}"), "copy", code.as_str()));
                actions.push(view.action(&format!("Paste {label}"), "paste", code));
            }
        }
        actions.push(view.action("Open on GitHub", "open", format!("{PAGE}{}.mdx", sdk::encode_component(name))));
        actions.push(refresh.clone());
        let category = ui::text(snippet, "category");
        let markdown = format!("# {}\n\n{}\n\n{body}", ui::escape_markdown(title), ui::escape_markdown(category));
        let detail = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
        ui::node("List.Item", json!({"id": name, "title": title, "keywords": [category], "actionIds": actions}), vec![detail])
    };
    let rows = snippets.iter().map(row).collect();
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search snippets or categories"});
    shared::finish(view, state, "1 LOC", ui::node("List", props, rows))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, fresh: bool) -> Value {
    let store = sdk::read_store(ctx, "snippets").await.unwrap_or_default();
    let saved = store["snippets"].as_array().filter(|list| !list.is_empty());
    let age = now().saturating_sub(store["time"].as_u64().unwrap_or(0));
    if let Some(saved) = saved.filter(|_| !fresh && age < DAY) {
        return list(state, saved);
    }
    match (download(ui::text(&payload["preferences"], "personalAccessToken")).await, saved) {
        (Ok(snippets), _) => {
            let copy = snippets.clone();
            // Without a saved copy the next start downloads again.
            let _ = sdk::update_store(ctx, "snippets", move |store| {
                *store = json!({"time": now(), "snippets": copy});
                Ok(())
            })
            .await;
            list(state, &snippets)
        }
        (Err(reason), Some(saved)) => shared::with_notice(list(state, saved), &format!("Showing the saved copy. {reason}"), false),
        (Err(reason), None) => failed(state, &reason),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(ctx, payload, state, false).await),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, text, "Copied to the clipboard").await,
                "paste" => shared::paste(ctx, text).await,
                "open" => ui::open_url(ctx, text).await,
                "settings" => shared::open_settings(ctx).await,
                verb => Ok(show(ctx, payload, state, verb == "refresh").await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "---\ncategory: Date Time\ntitle: 'It''s: a test 👋'\n---\n\n**JavaScript version**\n\n```js a.js\nconst a = 1;\nconst b = 2;\n```\n\n```ts a.ts\nconst a: number = 1;\n```\n\n```js examples.js\na(); // 1\n```\n";

    #[test]
    fn a_file_becomes_a_snippet() {
        let found = snippet("a-test", TEXT);
        assert_eq!((ui::text(&found, "title"), ui::text(&found, "category")), ("It's: a test 👋", "Date Time"));
        let body = ui::text(&found, "body");
        assert!(body.starts_with("**JavaScript") && body.ends_with("```"));
        assert_eq!(code(body, "js").unwrap(), "const a = 1;\nconst b = 2;");
        assert_eq!(code(body, "ts").unwrap(), "const a: number = 1;");
        assert_eq!(code(body, "tsx"), None);
        let bare = snippet("ёлка-two", "no front matter");
        assert_eq!((ui::text(&bare, "title"), ui::text(&bare, "body")), ("Ёлка two", "no front matter"));
        assert_eq!(ui::text(&snippet("", ""), "title"), "");
    }

    #[test]
    fn a_broken_archive_is_an_error() {
        assert!(unpack(b"").is_err() && unpack(b"<html>").is_err());
    }
}
