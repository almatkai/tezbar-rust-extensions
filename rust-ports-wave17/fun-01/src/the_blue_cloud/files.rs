//! Dropbox's list, search and download calls.
use super::account::{self, Account, Trouble};
use crate::shared;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};
use tokio::io::AsyncWriteExt;

const API: &str = "https://api.dropboxapi.com/2/files";
const CONTENT: &str = "https://content.dropboxapi.com/2/files/download";
/// Longer downloads would be ended by the app, so they stop with a message before that.
const LONGEST: Duration = Duration::from_secs(280);

/// What an answer other than 200 means.
fn refusal(status: u16, body: &Value) -> Trouble {
    let summary = ui::text(body, "error_summary");
    let other = |text: &str| Trouble::Other(text.to_owned());
    match status {
        401 if summary.starts_with("missing_scope") => Trouble::SignIn(
            "The Dropbox app may not read files. Turn on files.metadata.read and files.content.read for it, then sign in again.".into(),
        ),
        401 => Trouble::SignIn("Dropbox no longer accepts the sign-in.".into()),
        409 if summary.contains("not_found") => other("Dropbox could not find that. It may have been moved or deleted."),
        409 if summary.contains("restricted_content") => other("Dropbox has blocked this file"),
        409 if summary.contains("unsupported_file") => other("Dropbox can only export this document, not download it"),
        409 => other("Dropbox could not do that"),
        400 => other("Dropbox did not understand the request"),
        429 => other("Dropbox is receiving too many requests. Try again in a moment."),
        500.. => Trouble::Other(format!("Dropbox is having problems (HTTP {status}). Try again later.")),
        _ => Trouble::Other(format!("Dropbox returned HTTP {status}")),
    }
}

/// One call, repeated once with a new access token if the old one has ended.
async fn call(ctx: &ExtensionContext, payload: &Value, path: &str, body: &Value) -> Result<Value, Trouble> {
    let mut account = account::current(ctx, payload).await?;
    let mut reply = send(&account, path, body).await?;
    if reply.status == 401 && account.renewable {
        account::renew();
        account = account::current(ctx, payload).await?;
        reply = send(&account, path, body).await?;
    }
    if !reply.ok() {
        return Err(refusal(reply.status, &reply.json().unwrap_or_default()));
    }
    Ok(reply.json()?)
}

async fn send(account: &Account, path: &str, body: &Value) -> Result<web::Reply, String> {
    web::Request::post(format!("{API}/{path}"), body.clone()).bearer(&account.token).timeout(20).send().await
}

/// One page of a folder or of a search, as `{"entries", "cursor", "more"}`.
fn page(reply: &Value, search: bool) -> Result<Value, String> {
    let unreadable = "Dropbox gave an unreadable answer";
    let entries: Vec<Value> = if search {
        let matches = reply["matches"].as_array().ok_or(unreadable)?;
        matches.iter().map(|found| found["metadata"]["metadata"].clone()).collect()
    } else {
        reply["entries"].as_array().ok_or(unreadable)?.clone()
    };
    let known = |entry: &Value| {
        let kind = ui::text(entry, ".tag");
        let kept = json!({
            "folder": kind == "folder", "name": shared::show(&entry["name"]), "id": entry["id"], "path": entry["path_display"],
            "lower": entry["path_lower"], "preview": entry["preview_url"], "size": entry["size"], "changed": entry["server_modified"],
        });
        (matches!(kind, "folder" | "file") && kept["name"] != "").then_some(kept)
    };
    let cursor = ui::text(reply, "cursor");
    let more = reply["has_more"] == true && !cursor.is_empty();
    Ok(json!({"entries": entries.iter().filter_map(known).collect::<Vec<_>>(), "cursor": cursor, "more": more}))
}

pub struct Listing {
    pub entries: Vec<Value>,
    pub more: bool,
}

/// The first `pages` pages. An empty query lists the folder, anything else searches everywhere.
pub async fn list(ctx: &ExtensionContext, payload: &Value, folder: &str, query: &str, pages: u64, fresh: bool) -> Result<Listing, Trouble> {
    let mark = account::current(ctx, payload).await?.mark;
    let query = ui::bounded(query.trim(), 900);
    let search = !query.is_empty();
    let mut listing = Listing { entries: vec![], more: true };
    let mut cursor = String::new();
    for number in 0..pages.min(200) {
        let (path, body) = match (search, number) {
            (true, 0) => ("search_v2", json!({"query": query, "options": {"max_results": 100}})),
            (true, _) => ("search/continue_v2", json!({"cursor": cursor})),
            (false, 0) => ("list_folder", json!({"path": folder, "include_deleted": false, "limit": 100})),
            (false, _) => ("list_folder/continue", json!({"cursor": cursor})),
        };
        let key = format!("dropbox {mark} {path} {body}");
        let mut trouble = None;
        let loaded = shared::cached(&key, shared::age(fresh), async {
            match call(ctx, payload, path, &body).await {
                Ok(reply) => page(&reply, search),
                Err(why) => {
                    trouble = Some(why);
                    Err(String::new())
                }
            }
        })
        .await;
        let loaded: Arc<Value> = match loaded {
            Ok(loaded) => loaded,
            Err(text) => return Err(trouble.unwrap_or(Trouble::Other(text))),
        };
        listing.entries.extend(shared::list(&loaded["entries"]).iter().cloned());
        listing.more = loaded["more"] == true;
        cursor = ui::text(&loaded, "cursor").to_owned();
        if !listing.more {
            break;
        }
    }
    Ok(listing)
}

// ---- Download ----

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let made = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(30))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref().ok_or_else(|| "Could not start the HTTP client".into())
}

#[cfg(feature = "fixture-network")]
fn route(url: &str) -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) => url.replacen("https://", &format!("{origin}/"), 1),
        Err(_) => "http://127.0.0.1:9/".into(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn route(url: &str) -> String {
    url.to_owned()
}

/// JSON for a header: everything outside ASCII is escaped.
fn header_json(value: &Value) -> String {
    let mut out = String::new();
    for unit in value.to_string().encode_utf16() {
        match u8::try_from(unit) {
            Ok(byte) if (0x20..0x7f).contains(&byte) => out.push(char::from(byte)),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out
}

/// A file name that is valid on every system and cannot leave its folder.
fn safe_name(name: &str) -> String {
    let forbidden = |c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    let mut out = String::new();
    for letter in name.chars().map(|c| if forbidden(c) { '_' } else { c }) {
        // File systems allow 255 bytes; the rest is for " (2)".
        if out.len() + letter.len_utf8() > 200 {
            break;
        }
        out.push(letter);
    }
    let out = out.trim_matches([' ', '.']).to_owned();
    let stem = out.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    match (out.is_empty(), device) {
        (true, _) => "download".into(),
        (_, true) => format!("_{out}"),
        _ => out,
    }
}

/// "a.txt", "a (2).txt", "a (3).txt" and so on.
fn numbered(name: &str, number: usize) -> String {
    match (number, name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty())) {
        (1, _) => name.to_owned(),
        (_, Some((stem, end))) => format!("{stem} ({number}).{end}"),
        (_, None) => format!("{name} ({number})"),
    }
}

/// Gives the finished file its name without replacing another one.
fn settle(mut file: tempfile::NamedTempFile, folder: &Path, name: &str) -> Result<PathBuf, String> {
    for number in 1..1000 {
        let path = folder.join(numbered(name, number));
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if path.exists() => file = error.file,
            Err(_) => break,
        }
    }
    Err("The file could not be saved in the download folder".into())
}

pub async fn download(ctx: &ExtensionContext, payload: &Value, file: &str, name: &str, folder: &Path) -> Result<PathBuf, Trouble> {
    let work = async {
        let mut account = account::current(ctx, payload).await?;
        let mut again = account.renewable;
        let mut response = loop {
            let request = client()?
                .post(route(CONTENT))
                .bearer_auth(&account.token)
                .header("Dropbox-API-Arg", header_json(&json!({"path": file})));
            let sent = request.send().await.map_err(|_| "Could not reach Dropbox. Check your connection.".to_owned())?;
            if sent.status().as_u16() != 401 || !std::mem::take(&mut again) {
                break sent;
            }
            account::renew();
            account = account::current(ctx, payload).await?;
        };
        let status = response.status().as_u16();
        if status != 200 {
            let body: Value = response.json().await.unwrap_or_default();
            return Err(refusal(status, &body));
        }
        let unwritable = |_| "The file could not be saved in the download folder".to_owned();
        // Written next to its final place, so that a stopped download leaves nothing behind.
        let temp = tempfile::NamedTempFile::new_in(folder).map_err(unwritable)?;
        let mut out = tokio::fs::File::from_std(temp.reopen().map_err(unwritable)?);
        while let Some(part) = response.chunk().await.map_err(|_| "The connection dropped during the download".to_owned())? {
            out.write_all(&part).await.map_err(unwritable)?;
        }
        out.sync_all().await.map_err(unwritable)?;
        drop(out);
        let (folder, name) = (folder.to_owned(), safe_name(name));
        let saved = tokio::task::spawn_blocking(move || settle(temp, &folder, &name)).await;
        Ok(saved.map_err(|_| "Saving was interrupted".to_owned())??)
    };
    let late = "The download took longer than Tezbar allows. Open the file in the browser instead.";
    tokio::time::timeout(LONGEST, work).await.map_err(|_| Trouble::Other(late.into()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_plain_ascii() {
        let text = header_json(&json!({"path": "/Фото 🎉\u{7f}\"x\n"}));
        assert!(text.bytes().all(|b| (0x20..0x7f).contains(&b)), "{text}");
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!({"path": "/Фото 🎉\u{7f}\"x\n"}));
    }

    #[test]
    fn names_stay_in_their_folder() {
        for (name, safe) in [("a/b\\c:d.txt", "a_b_c_d.txt"), ("..", "download"), ("", "download"), ("con.txt", "_con.txt"), ("COM1", "_COM1"), ("Комиссия.pdf", "Комиссия.pdf"), ("x. ", "x")] {
            assert_eq!(safe_name(name), safe, "{name}");
        }
        assert!(safe_name(&"🎉".repeat(500)).len() <= 200);
    }

    #[test]
    fn taken_names_get_a_number() {
        assert_eq!((numbered("a.txt", 1), numbered("a.txt", 2), numbered(".env", 2), numbered("b", 3)), ("a.txt".into(), "a (2).txt".into(), ".env (2)".into(), "b (3)".into()));
        let folder = tempfile::tempdir().unwrap();
        for expected in ["a.txt", "a (2).txt", "a (3).txt"] {
            let path = settle(tempfile::NamedTempFile::new_in(folder.path()).unwrap(), folder.path(), "a.txt").unwrap();
            assert_eq!(path, folder.path().join(expected));
        }
    }

    #[test]
    fn pages_of_both_kinds() {
        let file = json!({".tag": "file", "name": "a", "id": "id:1", "size": 3});
        let listed = page(&json!({"entries": [file, {".tag": "deleted", "name": "x"}, 4], "cursor": "c", "has_more": true}), false).unwrap();
        assert_eq!((listed["entries"].as_array().unwrap().len(), &listed["more"]), (1, &json!(true)));
        let found = page(&json!({"matches": [{"metadata": {".tag": "metadata", "metadata": file}}, {"metadata": {".tag": "other"}}], "has_more": true}), true).unwrap();
        assert_eq!((&found["entries"][0]["id"], &found["more"]), (&json!("id:1"), &json!(false)));
        assert!(page(&json!({"odd": 1}), false).is_err() && page(&Value::Null, true).is_err());
    }

    #[test]
    fn refusals_tell_what_to_do() {
        let text = |status, summary: &str| match refusal(status, &json!({"error_summary": summary})) {
            Trouble::SignIn(text) => format!("sign in: {text}"),
            Trouble::Other(text) => text,
        };
        assert!(text(401, "expired_access_token/").starts_with("sign in: Dropbox no longer"));
        assert!(text(401, "missing_scope/..").contains("files.content.read"));
        assert!(text(409, "path/not_found/..").contains("could not find") && text(503, "").contains("503"));
    }
}
