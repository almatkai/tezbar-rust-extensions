//! What stays on this computer: the hotkeys, and the last actions with the clipboard contents they
//! were used on. Pictures of the history lie beside it as files and go away with their entry.
use crate::kit::{self, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

const HOTKEYS: &str = "hotkeys";
const HISTORY: &str = "history";
const MOST_HISTORY: usize = 200;
const MOST_BYTES: usize = 3_000_000;
pub const MOST_PICTURE: usize = 20 * 1024 * 1024;

/// Name, title and sign of the icons for a hotkey.
pub const ICONS: [(&str, &str, &str); 16] = [
    ("dot", "Dot", "🔵"),
    ("reply", "Reply", "↩️"),
    ("document", "Document", "📄"),
    ("question", "Question Mark", "❓"),
    ("pencil", "Pencil", "✏️"),
    ("globe", "Globe", "🌐"),
    ("code", "Code", "💻"),
    ("calendar", "Calendar", "📅"),
    ("envelope", "Envelope", "✉️"),
    ("hammer", "Hammer", "🔨"),
    ("star", "Star", "⭐️"),
    ("heart", "Heart", "❤️"),
    ("bolt", "Bolt", "⚡️"),
    ("eye", "Eye", "👁️"),
    ("magnifier", "Magnifying Glass", "🔍"),
    ("text", "Text", "🔤"),
];

pub fn sign(name: &str) -> Value {
    kit::icon(ICONS.iter().find(|(id, _, _)| *id == name).map_or("🔵", |(_, _, sign)| sign), "blue")
}

fn first_hotkeys() -> Value {
    let hotkeys = [
        ("professional-reply", "Professional Reply", "Write a professional answer", "Write a short, professional reply to the message below. Keep to the tone of the conversation. Give only the reply itself:", "reply"),
        ("casual-reply", "Casual Reply", "Write a relaxed answer", "Write a short, relaxed reply to the message below. Keep to the tone of the conversation. Give only the reply itself:", "reply"),
        ("email", "Email", "Write an email", "Write an email with a subject line and a body from the following:", "envelope"),
        ("summarize", "Summarize", "Make it short", "Sum up the following clearly and in few words:", "document"),
        ("explain", "Explain", "Put it in simple words", "Explain the following in plain words that anyone understands:", "question"),
        ("improve", "Improve Writing", "Better grammar and style", "Correct the grammar of the following text and make its style better and clearer:", "pencil"),
    ];
    hotkeys.iter().map(|(id, title, subtitle, prompt, icon)| json!({"id": id, "title": title, "subtitle": subtitle, "prompt": prompt, "icon": icon})).collect()
}

/// Counts the changes of the hotkeys, so that every open window knows when its list is old.
static CHANGES: AtomicU64 = AtomicU64::new(1);

pub fn version() -> u64 {
    CHANGES.load(Ordering::SeqCst)
}

fn or_first(saved: &Value) -> Vec<Value> {
    kit::array(if saved.is_array() { saved } else { return kit::array(&first_hotkeys()).to_vec() }).iter().filter(|one| one["id"].is_string()).cloned().collect()
}

pub async fn hotkeys(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(or_first(&sdk::read_store(ctx, HOTKEYS).await?["hotkeys"]))
}

async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), Fault> {
    let edit = move |old: Value| {
        let mut all = or_first(&old);
        work(&mut all);
        json!(all)
    };
    kit::change(ctx, HOTKEYS, "hotkeys", edit).await?;
    CHANGES.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// Replaces the hotkey with the same id, or adds a new one at the end.
pub async fn save_hotkey(ctx: &ExtensionContext, hotkey: Value) -> Result<(), Fault> {
    change(ctx, move |all| match all.iter_mut().find(|one| one["id"] == hotkey["id"]) {
        Some(one) => *one = hotkey,
        None => all.push(hotkey),
    })
    .await
}

pub async fn delete_hotkey(ctx: &ExtensionContext, id: String) -> Result<(), Fault> {
    change(ctx, move |all| all.retain(|one| one["id"] != id)).await
}

pub async fn reset_hotkeys(ctx: &ExtensionContext) -> Result<(), Fault> {
    change(ctx, |all| *all = or_first(&Value::Null)).await
}

/// Pictures of open windows, as base64. They reach the disk only with the history.
static PICTURES: std::sync::Mutex<VecDeque<(String, String)>> = std::sync::Mutex::new(VecDeque::new());

/// Remembers a picture until eight newer ones came, and answers with its name.
pub fn hold(picture: String) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut held = kit::lock(&PICTURES);
    if let Some((name, _)) = held.iter().find(|(_, one)| *one == picture) {
        return name.clone();
    }
    let name = format!("p{}x{}", kit::now(), NEXT.fetch_add(1, Ordering::SeqCst));
    held.push_back((name.clone(), picture));
    if held.len() > 8 {
        held.pop_front();
    }
    name
}

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("pictures")
}

fn path(folder: &Path, name: &str) -> Option<PathBuf> {
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| folder.join(format!("{name}.png")))
}

/// A picture as base64, from an open window or from the history.
pub async fn picture(ctx: &ExtensionContext, name: &str) -> Result<String, Fault> {
    if let Some((_, picture)) = kit::lock(&PICTURES).iter().find(|(one, _)| one == name) {
        return Ok(picture.clone());
    }
    let gone = "The picture is no longer kept. Copy it again.";
    let bytes = tokio::fs::read(path(&folder(ctx), name).ok_or(gone)?).await.map_err(|_| gone)?;
    Ok(STANDARD.encode(bytes))
}

/// Deletes the picture files that no entry names.
async fn sweep(folder: &Path, entries: &Value) {
    let Ok(mut files) = tokio::fs::read_dir(folder).await else { return };
    while let Ok(Some(file)) = files.next_entry().await {
        let name = file.file_name().to_string_lossy().trim_end_matches(".png").to_owned();
        if !kit::array(entries).iter().any(|entry| entry["clip"]["picture"] == name.as_str()) {
            let _ = tokio::fs::remove_file(file.path()).await;
        }
    }
}

/// One change of the history at a time, so that no picture is swept away before its entry is there.
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn keep(old: &Value, entry: Value, limit: usize) -> Vec<Value> {
    let mut size = 0;
    std::iter::once(&entry)
        .chain(kit::array(old))
        .take(limit)
        .take_while(|one| {
            size += one.to_string().len();
            size <= MOST_BYTES
        })
        .cloned()
        .collect()
}

/// Puts an action at the top of the history, which keeps `limit` of them.
pub async fn remember(ctx: &ExtensionContext, mut entry: Value, limit: usize) -> Result<(), Fault> {
    if limit == 0 {
        return Ok(());
    }
    let _one = BUSY.lock().await;
    let name = kit::text(&entry["clip"], "picture").to_owned();
    if let Some(file) = path(&folder(ctx), &name) {
        let bytes = STANDARD.decode(picture(ctx, &name).await?).map_err(|_| "The picture could not be saved")?;
        tokio::fs::create_dir_all(folder(ctx)).await.map_err(|_| "The picture could not be saved")?;
        tokio::fs::write(file, bytes).await.map_err(|_| "The picture could not be saved")?;
    }
    entry["id"] = json!(format!("h{}", kit::now()));
    let entries = kit::change(ctx, HISTORY, "entries", move |old| json!(keep(&old, entry, limit.min(MOST_HISTORY)))).await?;
    sweep(&folder(ctx), &entries).await;
    Ok(())
}

pub async fn history(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(kit::array(&sdk::read_store(ctx, HISTORY).await?["entries"]).to_vec())
}

pub async fn clear_history(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _one = BUSY.lock().await;
    let entries = kit::change(ctx, HISTORY, "entries", |_| json!([])).await?;
    sweep(&folder(ctx), &entries).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_stays_small() {
        let old = json!([{"id": "1"}, {"id": "2"}, {"id": "3"}]);
        assert_eq!(keep(&old, json!({"id": "0"}), 3), vec![json!({"id": "0"}), json!({"id": "1"}), json!({"id": "2"})]);
        assert_eq!(keep(&Value::Null, json!({"id": "0"}), 5).len(), 1);
        let big = |id: u32| json!({"id": id, "text": "x".repeat(1_200_000)});
        assert_eq!(keep(&json!([big(1), big(2), big(3)]), json!({"id": 0}), 100).len(), 3);
    }

    #[test]
    fn picture_names_cannot_leave_the_folder() {
        let folder = Path::new("/srv/x");
        assert!(path(folder, "p12x3").is_some());
        for bad in ["", "../a", "a/b", "a.b", "é"] {
            assert!(path(folder, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn hotkeys_have_known_icons() {
        assert_eq!(or_first(&Value::Null).len(), 6);
        assert!(or_first(&Value::Null).iter().all(|one| ICONS.iter().any(|(id, _, _)| one["icon"] == *id)));
        assert_eq!(or_first(&json!([{"id": "a"}, 5])), vec![json!({"id": "a"})]);
        assert!(or_first(&json!([])).is_empty());
    }
}
