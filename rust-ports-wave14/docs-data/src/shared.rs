//! What the ten extensions share: downloads kept on disk with an expiry, parsed data kept in
//! memory, the common actions, and the screens for lists, setup and failures.
use serde_json::{json, Value};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const REFRESH: &str = "extension:refresh-session";
pub const DISPOSE: &str = "extension:dispose-session";

pub const DAY: u64 = 24 * 60 * 60;
/// After a failed update the old copy is used this long before the next attempt.
const RETRY: u64 = 5 * 60;
/// Pages kept per folder. The oldest ones go first.
const KEPT_FILES: usize = 300;
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: Duration = Duration::from_millis(250);

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the user typed, as one short line.
pub fn typed(payload: &Value) -> String {
    ui::clean_line(ui::text(payload, "searchText"), 200)
}

// ---------------------------------------------------------------- Downloads on disk

pub struct Stored {
    pub bytes: Vec<u8>,
    /// Why this is an older copy, when an update failed.
    pub notice: Option<String>,
}

pub struct Place<'a> {
    pub folder: &'static str,
    pub name: &'a str,
    pub max_age: u64,
}

/// A file name made from any text: a readable part, and a hash so that two never collide.
fn file_name(name: &str) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let readable: String = name.chars().filter(char::is_ascii_alphanumeric).take(40).collect();
    format!("{readable}-{hash:016x}")
}

fn read_stored(path: &Path) -> Option<(Vec<u8>, u64)> {
    let changed = std::fs::metadata(path).ok()?.modified().ok()?;
    let age = SystemTime::now().duration_since(changed).map_or(0, |age| age.as_secs());
    Some((std::fs::read(path).ok()?, age))
}

fn write_stored(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    std::io::Write::write_all(&mut temp, bytes)?;
    temp.persist(path).map_err(|e| e.error)?;
    let mut files: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(folder)?
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    if files.len() > KEPT_FILES {
        files.sort();
        for (_, old) in files.iter().take(files.len() - KEPT_FILES) {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(())
}

/// Returns the stored copy while it is young, otherwise downloads. An older copy is better than
/// an error. Only an answer that `usable` accepts is stored.
pub async fn fetch(
    ctx: &ExtensionContext,
    place: Place<'_>,
    force: bool,
    request: web::Request,
    usable: fn(&[u8]) -> bool,
) -> Result<Stored, String> {
    let path = ctx.paths.data_dir.join(place.folder).join(file_name(place.name));
    let source = path.clone();
    let stored = tokio::task::spawn_blocking(move || read_stored(&source)).await.ok().flatten();
    let stored = stored.filter(|(bytes, _)| usable(bytes));
    let old = match stored {
        Some((bytes, age)) if !force && age < place.max_age => return Ok(Stored { bytes, notice: None }),
        old => old,
    };
    let fresh = match request.send().await.and_then(web::Reply::success) {
        Ok(reply) if usable(&reply.body) => Ok(reply.body),
        Ok(_) => Err("The service sent an answer this extension cannot read".to_owned()),
        Err(error) => Err(error),
    };
    match (fresh, old) {
        (Ok(bytes), _) => {
            // Without a stored copy the next start downloads again; that is not an error now.
            let copy = bytes.clone();
            let _ = tokio::task::spawn_blocking(move || write_stored(&path, &copy)).await;
            Ok(Stored { bytes, notice: None })
        }
        (Err(error), Some((bytes, _))) => Ok(Stored { bytes, notice: Some(error) }),
        (Err(error), None) => Err(error),
    }
}

/// Removes everything stored in a folder.
pub async fn forget(ctx: &ExtensionContext, folder: &str) {
    let folder = ctx.paths.data_dir.join(folder);
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(folder)).await;
}

// ---------------------------------------------------------------- Parsed data in memory

pub struct Loaded<T> {
    pub data: Arc<T>,
    pub notice: Option<String>,
}

struct Entry<T> {
    key: String,
    until: Instant,
    notice: Option<String>,
    data: Arc<T>,
}

/// The last parsed catalog, so that typing does not read and parse the file again.
pub struct Memory<T>(Mutex<Option<Entry<T>>>);

impl<T> Memory<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub async fn load<F>(&self, key: &str, force: bool, make: F) -> Result<Loaded<T>, String>
    where
        F: Future<Output = Result<(T, Option<String>), String>>,
    {
        if !force {
            let slot = lock(&self.0);
            if let Some(entry) = slot.as_ref().filter(|e| e.key == key && Instant::now() < e.until) {
                return Ok(Loaded { data: entry.data.clone(), notice: entry.notice.clone() });
            }
        }
        let (data, notice) = make.await?;
        let data = Arc::new(data);
        let seconds = if notice.is_some() { RETRY } else { DAY };
        *lock(&self.0) = Some(Entry {
            key: key.into(),
            until: Instant::now() + Duration::from_secs(seconds),
            notice: notice.clone(),
            data: data.clone(),
        });
        Ok(Loaded { data, notice })
    }

    pub fn clear(&self) {
        *lock(&self.0) = None;
    }
}

// ---------------------------------------------------------------- Actions

/// Actions that mean the same in every extension of this lane.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied to clipboard").await,
        "paste" => paste(ctx, text).await,
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .map(|_| sdk::unchanged()),
        _ => return None,
    })
}

async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the active app")?;
    Ok(sdk::unchanged())
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

// ---------------------------------------------------------------- Screens

/// A list whose rows the extension finds itself.
pub fn search_list(kind: &str, query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    ui::node(
        kind,
        json!({
            "searchText": query,
            "searchBarPlaceholder": placeholder,
            "filtering": false,
            "__hasServerSearch": true,
        }),
        rows,
    )
}

/// A row that says why the data is older or shorter than it should be.
pub fn stale_row(view: &mut ui::View, reason: &str) -> Value {
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut row = ui::list_item("stale", "Not everything is up to date", reason, None, vec![refresh]);
    row["props"]["icon"] = json!("ExclamationMark");
    ui::section("Update failed", vec![row])
}

/// The empty state of a list after a failure. The search field stays usable.
pub fn trouble(view: &mut ui::View, heading: &str, reason: &str, extra: &[String]) -> Value {
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    ids.extend_from_slice(extra);
    let mut empty = ui::empty("List.EmptyView", heading, reason, &ids);
    empty["props"]["icon"] = json!("ExclamationMark");
    empty
}

/// A page inside a command that failed to load, with a way back.
pub fn trouble_page(mut view: ui::View, state: &mut Value, title: &str, reason: &str, url: &str) -> Value {
    let markdown = format!(
        "# {}\n\n{}\n\nChoose Refresh to try again.",
        ui::escape_markdown(title),
        ui::escape_markdown(reason)
    );
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if !url.is_empty() {
        ids.push(view.action("Open in Browser", "open", url));
    }
    let root = page(&mut view, markdown, ids, vec![]);
    view.finish(state, title, root)
}

/// A document that Back leaves. Metadata rows are made with `label` and `link`.
pub fn page(view: &mut ui::View, markdown: String, action_ids: Vec<String>, metadata: Vec<Value>) -> Value {
    let back = view.callback("back", Value::Null);
    let mut root = ui::node(
        "Detail",
        json!({"markdown": markdown, "actionIds": action_ids, "backActionId": back}),
        vec![],
    );
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    root
}

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

pub fn separator(kind: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![])
}

/// A link row, or plain text when the address is not one a browser should open.
pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => ui::node(
            &format!("{kind}.Metadata.Link"),
            json!({"title": title, "text": text, "target": target}),
            vec![],
        ),
        None => label(kind, title, text),
    }
}

/// Code inside a line of markdown, whatever backticks it contains.
pub fn code_span(text: &str) -> String {
    let text = ui::clean_line(text, 2000);
    if text.is_empty() {
        return String::new();
    }
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if longest > 0 { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// A code block, whatever backticks it contains.
pub fn code_block(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{}\n{fence}", text.trim_end())
}

/// Text cut at a character boundary, with a note when something is missing.
pub fn cut(markdown: String, max_bytes: usize) -> String {
    if markdown.len() <= max_bytes {
        return markdown;
    }
    let mut end = max_bytes;
    while !markdown.is_char_boundary(end) {
        end -= 1;
    }
    let mut kept = markdown[..end].to_owned();
    // A cut inside a code block would turn the note into code.
    if kept.lines().filter(|line| line.trim_start().starts_with("```")).count() % 2 == 1 {
        kept.push_str("\n```");
    }
    kept.push_str("\n\n*The page is longer than what is shown here. Open it in the browser for the rest.*");
    kept
}

/// "2 days ago", from a time stamp the service sent.
pub fn ago(stamp: &str, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
    let then = chrono::DateTime::parse_from_rfc3339(stamp).ok()?;
    let minutes = now.signed_duration_since(then).num_minutes();
    let (count, unit) = match minutes {
        i64::MIN..=0 => return Some("just now".into()),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        1440..=43_199 => (minutes / 1440, "day"),
        43_200..=525_599 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    Some(format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" }))
}

/// 30299 as "30,299".
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_plain_and_distinct() {
        let long = "x".repeat(5000);
        for name in ["../../etc/passwd", "страница.html", "", "a:b", "con", &long] {
            let file = file_name(name);
            assert!(file.len() < 60 && file.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{file}");
        }
        assert_ne!(file_name("a/b"), file_name("ab"));
    }

    #[test]
    fn code_survives_backticks() {
        assert_eq!(code_span("x"), "`x`");
        assert_eq!(code_span("a `b` c"), "`` a `b` c ``");
        assert_eq!(code_span(""), "");
        assert_eq!(code_block("css", "a\n```\nb\n"), "````css\na\n```\nb\n````");
    }

    #[test]
    fn long_pages_are_cut_between_characters() {
        let text = cut("при\u{1f642}вет".repeat(100), 101);
        assert!(text.starts_with("при") && text.ends_with("for the rest.*"));
        assert_eq!(cut("short".into(), 100), "short");
        assert!(cut(format!("```\n{}", "x".repeat(200)), 100).contains("x\n```\n"));
    }

    #[test]
    fn times_and_numbers_read_well() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z").unwrap().to_utc();
        assert_eq!(ago("2026-12-24T11:59:00Z", now).as_deref(), Some("1 minute ago"));
        assert_eq!(ago("2026-12-22T07:00:00-05:00", now).as_deref(), Some("2 days ago"));
        assert_eq!(ago("2020-01-01T00:00:00Z", now).as_deref(), Some("6 years ago"));
        assert_eq!(ago("2027-01-01T00:00:00Z", now).as_deref(), Some("just now"));
        assert_eq!(ago("yesterday", now), None);
        assert_eq!((grouped(0), grouped(999), grouped(30299), grouped(1234567)), ("0".into(), "999".into(), "30,299".into(), "1,234,567".into()));
    }

    #[test]
    fn unusable_links_become_text() {
        assert_eq!(link("Detail", "Home", "x", "javascript:alert(1)")["type"], "Detail.Metadata.Label");
        assert_eq!(link("Detail", "Home", "x", "https://a.org")["props"]["target"], "https://a.org/");
    }
}
