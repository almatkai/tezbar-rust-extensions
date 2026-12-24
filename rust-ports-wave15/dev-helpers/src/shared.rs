//! Shared by the lane: host calls, notices, long lists, files and web addresses.
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";

/// Rows added each time the end of a list is reached.
pub const PAGE: usize = 100;
/// The most rows one view may hold; a search finds the rest.
const MOST: usize = 1000;

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

// ---------------------------------------------------------------- Views

/// Finishes a view that changes only when something happens.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_toast(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(text, "", success)["effects"].take();
    reply
}

/// An empty list that says why, with its own actions.
pub fn nothing(title: &str, text: &str, action_ids: &[String]) -> Value {
    ui::empty("List.EmptyView", title, text, action_ids)
}

pub fn label(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

pub fn separator() -> Value {
    ui::node("Detail.Metadata.Separator", json!({}), vec![])
}

/// A link row, or plain text when the address is not one a browser should open.
pub fn link(title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => ui::node(
            "Detail.Metadata.Link",
            json!({"title": title, "text": text, "target": target}),
            vec![],
        ),
        None => label(title, text),
    }
}

pub fn metadata(rows: Vec<Value>) -> Value {
    ui::node("Detail.Metadata", json!({}), rows)
}

/// A code block whose fence is longer than any run of backticks inside.
pub fn fenced(language: &str, text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{text}\n{fence}")
}

/// Text cut to a number of characters, with a mark where something is missing.
pub fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text.to_owned(),
    }
}

/// How many rows to show now. `load-more` raises it, a new search resets it.
pub fn shown(state: &Value) -> usize {
    state["shown"].as_u64().map_or(PAGE, |n| (n as usize).clamp(PAGE, MOST))
}

pub fn show_more(state: &mut Value) {
    state["shown"] = json!(shown(state) + PAGE);
}

pub fn has_more(state: &Value, total: usize) -> bool {
    let shown = shown(state);
    shown < total && shown < MOST
}

/// `1,234 schemas`, or `100 of 1,234 schemas`.
pub fn counted(state: &Value, total: usize, noun: &str) -> String {
    let shown = shown(state).min(total);
    if shown < total {
        format!("{shown} of {total} {noun}")
    } else {
        format!("{total} {noun}")
    }
}

// ---------------------------------------------------------------- Host

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title": title, "message": title, "detail": detail, "type": "warning",
                   "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0}),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1))
}

fn text_of(reply: Value) -> Option<String> {
    let text = reply.as_str().or_else(|| reply["text"].as_str())?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

pub async fn selected_text(ctx: &ExtensionContext) -> Option<String> {
    text_of(ctx.host("host.selection.read", json!({"kind": "text"})).await.ok()?)
}

pub async fn clipboard_text(ctx: &ExtensionContext) -> Option<String> {
    text_of(ctx.host("host.clipboard.read", json!({"format": "text"})).await.ok()?)
}

/// Gives the focus back to the app underneath, so that its selection can be read.
pub async fn hide_window(ctx: &ExtensionContext) {
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_ok() {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")
}

/// Runs work that takes a while, or nests deeply, away from the protocol loop.
pub async fn compute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    const FAILED: &str = "The text could not be processed";
    let (done, result) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || drop(done.send(work())))
        .map_err(|_| FAILED)?;
    result.await.map_err(|_| FAILED.into())
}

// ---------------------------------------------------------------- Small values

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64)
}

/// An id that no other saved item has.
pub fn new_id() -> String {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    let random: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{:x}-{random}", now_ms())
}

// ---------------------------------------------------------------- Addresses

/// The web address that makes up all of `text`. `https://` is assumed when it is missing.
/// Addresses that carry a password are refused.
pub fn web_url(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.is_empty() || text.len() > 4096 {
        return None;
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '\\')) {
        return None;
    }
    let explicit = text.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    let url = if explicit { Url::parse(text) } else { Url::parse(&format!("https://{text}")) }.ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if explicit {
        return url.host_str().is_some().then_some(url);
    }
    // Without a scheme it has to look like a host name: `localhost`, `mailto:x` and `1.2.3` do not.
    let host = text.split(['/', '?', '#']).next()?;
    let port_only = host.split_once(':').is_none_or(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()));
    let Host::Domain(name) = url.host()? else { return None };
    let named = name.rsplit_once('.').is_some_and(|(rest, last)| {
        !rest.is_empty() && (last.starts_with("xn--") || (last.len() > 1 && last.bytes().all(|b| b.is_ascii_alphabetic())))
    });
    (port_only && named).then_some(url)
}

pub fn redirect_target(from: &Url, reply: &web::Reply) -> Option<Url> {
    if !matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let next = from.join(reply.header("location")?).ok()?;
    (matches!(next.scheme(), "http" | "https") && next.host_str().is_some()).then_some(next)
}

/// Loads a page and says where it was found after up to five redirects.
pub async fn load(url: &Url, accept: &str, limit: usize, seconds: u64) -> Result<(web::Reply, Url), String> {
    let mut at = url.clone();
    for _ in 0..=5 {
        let reply = web::Request::new(Method::GET, at.as_str())
            .header("User-Agent", "Mozilla/5.0 (compatible; Tezbar-Extension/0.1)")
            .header("Accept", accept)
            .allow_http()
            .limit(limit)
            .timeout(seconds)
            .send()
            .await?;
        match redirect_target(&at, &reply) {
            Some(next) => at = next,
            None => return Ok((reply, at)),
        }
    }
    Err("The address redirects too many times".into())
}

/// `%D0%B9` as the letter it stands for. Text that is not valid stays as it is.
pub fn unescaped(text: &str) -> String {
    let mut bytes = vec![];
    let mut rest = text.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
        match (first, hex(after.first()), hex(after.get(1))) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            _ => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned())
}

// ---------------------------------------------------------------- Files

/// The user's Downloads folder. The test build only accepts a folder named by the test.
pub fn downloads() -> Result<PathBuf, String> {
    #[cfg(feature = "fixture-network")]
    let folder = std::env::var_os("TEZBAR_PORT_DOWNLOADS").map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    let folder = dirs::download_dir();
    folder.filter(|f| f.is_dir()).ok_or_else(|| "Could not find your Downloads folder".into())
}

/// A file name made from a title, without characters or names that Windows refuses.
pub fn file_stem(title: &str, fallback: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(80)
        .collect();
    let clean = clean.trim_matches(|c: char| matches!(c, '.' | '-') || c.is_whitespace());
    if clean.is_empty() {
        return fallback.to_owned();
    }
    let device = clean.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |prefix: &str| {
        device.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    format!("{}{clean}", if reserved { "_" } else { "" })
}

/// Saves to Downloads without replacing anything. Answers the name of the file.
pub async fn save_download(stem: String, extension: &'static str, bytes: Vec<u8>) -> Result<String, String> {
    let folder = downloads()?;
    tokio::task::spawn_blocking(move || save_new(&folder, &stem, extension, &bytes))
        .await
        .map_err(|_| "Saving the file was interrupted")?
}

fn save_new(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<String, String> {
    for attempt in 0..1000 {
        let name = match attempt {
            0 => format!("{stem}.{extension}"),
            n => format!("{stem} ({n}).{extension}"),
        };
        let path = folder.join(&name);
        match std::fs::File::options().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if file.write_all(bytes).is_err() {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err("The file could not be saved. Check the free space on your disk.".into());
                }
                return Ok(name);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err("The file could not be saved to your Downloads folder".into()),
        }
    }
    Err("There are too many files with that name already".into())
}

/// Waits for a future, but not longer than `seconds`.
pub async fn within<T>(seconds: u64, work: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(Duration::from_secs(seconds), work)
        .await
        .unwrap_or_else(|_| Err("This took too long. Try again later.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_recognised() {
        let read = |text: &str| web_url(text).map(String::from);
        assert_eq!(read(" example.com/a ").as_deref(), Some("https://example.com/a"));
        assert_eq!(read("http://localhost:8080/x").as_deref(), Some("http://localhost:8080/x"));
        assert_eq!(read("example.com:8443").as_deref(), Some("https://example.com:8443/"));
        assert_eq!(read("пример.рф").as_deref(), Some("https://xn--e1afmkfd.xn--p1ai/"));
        let long = format!("https://example.com/{}", "a".repeat(5000));
        for bad in ["", "hello", "1.2.3", "localhost", "me@example.com", "https://u:p@example.com", "ftp://a.com",
            "javascript:alert(1)", "mailto:a.com", "a b.com", "😀", "https://", &long] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn percent_signs_are_decoded() {
        for (text, wanted) in [("%D0%B9-a", "й-a"), ("100%", "100%"), ("%ff", "%ff"), ("%zz%4", "%zz%4"), ("", "")] {
            assert_eq!(unescaped(text), wanted);
        }
    }

    #[test]
    fn names_are_safe_for_files() {
        for (title, wanted) in [
            ("a/b: c?", "a-b- c"),
            ("..\\..\\evil", "evil"),
            ("con", "_con"),
            ("COM1.x", "_COM1.x"),
            ("Комета 🙂", "Комета 🙂"),
            ("", "file"),
            ("...", "file"),
        ] {
            assert_eq!(file_stem(title, "file"), wanted, "{title}");
        }
        assert_eq!(file_stem(&"я".repeat(5000), "file").chars().count(), 80);
    }

    #[test]
    fn files_are_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(save_new(folder.path(), "a", "txt", b"1").unwrap(), "a.txt");
        assert_eq!(save_new(folder.path(), "a", "txt", b"2").unwrap(), "a (1).txt");
        assert_eq!(std::fs::read(folder.path().join("a.txt")).unwrap(), b"1");
    }

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!(cut("привет", 3), "при…");
        assert_eq!(cut("👋", 3), "👋");
        assert_eq!(fenced("x", "a ``` b"), "````x\na ``` b\n````");
    }
}
