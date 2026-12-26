//! Downloads videos, music and pictures from a link through a Tails server.
mod service;

use crate::{files, kit::{self, text, After, App, Fault, View, ASIDE}, tray::{self, Menu, Wish}};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use service::{Saved, Service};
use std::{path::{Path, PathBuf}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::time::Instant;

const HISTORY: &str = "history";
const MOST: usize = 500;
/// The app ends a command after five minutes; this leaves time to clean up and to answer.
const PATIENCE: Duration = Duration::from_secs(280);
/// Files that only play or show something when they are opened.
const HARMLESS: [&str; 21] = [
    "mp4", "webm", "mkv", "mov", "m4v", "avi", "mp3", "m4a", "aac", "ogg", "opus", "wav", "flac", "jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "bmp",
];

fn wish(payload: &Value) -> Wish {
    let set = |name: &str| kit::preference(payload, name);
    Wish { access: json!({"key": set("apiToken")}), preferences: json!({"instance": set("instanceUrl"), "folder": set("downloadDirectory")}) }
}

fn service(wish: &Wish) -> Result<Service, Fault> {
    Service::new(text(&wish.access, "key"), text(&wish.preferences, "instance"))
}

fn folder(wish: &Wish) -> Result<PathBuf, Fault> {
    let raw = text(&wish.preferences, "folder").trim();
    if matches!(raw, "" | "~/Downloads") {
        return Ok(files::downloads());
    }
    files::folder(raw).ok_or_else(|| Fault::setup("Check the Download Folder", "Enter the full path of the download folder in the extension settings."))
}

/// A web address in a text that holds nothing else.
fn address(raw: &str) -> Option<String> {
    web::safe_link(raw.trim())
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// Adds finished files to the history. The files are there even when that fails.
async fn remember(ctx: &ExtensionContext, saved: &Saved, url: &str, platform: &str) -> Result<(), String> {
    let now = Utc::now().timestamp_millis();
    let new: Vec<Value> = saved.paths.iter().map(|path| json!({"id": kit::unique(), "url": url, "path": path.to_string_lossy(), "platform": platform, "at": now})).collect();
    kit::change(ctx, HISTORY, move |store| {
        let entries = new.into_iter().chain(kit::array(&store["entries"]).iter().cloned()).take(MOST).collect::<Vec<_>>();
        *store = json!({"entries": entries});
        Ok(())
    })
    .await
}

/// "Downloaded a.mp4"; a file that is missing makes it an error.
fn outcome(saved: &Saved) -> Result<String, Fault> {
    let done = match saved.paths.as_slice() {
        [] => return Err(Fault::titled("Download Failed", saved.why.as_str())),
        [one] => format!("Downloaded {}", name(one)),
        more => format!("Downloaded {} files", more.len()),
    };
    if saved.failed == 0 { Ok(done) } else { Err(Fault::titled(&format!("{done}, {} Failed", saved.failed), saved.why.as_str())) }
}

/// Everything behind a link in its best version.
async fn quick(ctx: &ExtensionContext, wish: &Wish, url: &str) -> Result<String, Fault> {
    let until = Instant::now() + PATIENCE;
    let (service, folder) = (service(wish)?, folder(wish)?);
    let media = service.look_up(url).await?;
    if kit::array(&media["items"]).is_empty() {
        return Err(Fault::titled("Nothing to Download", "There is nothing to download from that link."));
    }
    let outputs = service.outputs(&media, &json!({}), until).await?;
    let saved = service.save(&outputs, &folder, until).await;
    remember(ctx, &saved, url, text(&media, "platform")).await?;
    outcome(&saved)
}

// ---- Texts ----

fn bytes(number: &Value) -> String {
    let mut size = number.as_f64().filter(|n| *n >= 1.0).unwrap_or(0.0);
    if size == 0.0 {
        return String::new();
    }
    for unit in ["B", "KB", "MB"] {
        if size < 1024.0 {
            return if unit == "B" { format!("{size:.0} B") } else { format!("{size:.1} {unit}") };
        }
        size /= 1024.0;
    }
    format!("{size:.1} GB")
}

fn duration(seconds: &Value) -> String {
    match seconds.as_f64().filter(|s| (0.0..1e9).contains(s)) {
        Some(seconds) => format!("{}:{:02}", seconds as u64 / 60, seconds as u64 % 60),
        None => String::new(),
    }
}

fn size(item: &Value) -> String {
    match (item["width"].as_u64(), item["height"].as_u64()) {
        (Some(width), Some(height)) => format!("{width}×{height}"),
        _ => String::new(),
    }
}

fn joined(parts: &[String]) -> String {
    parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

fn posted(raw: &Value) -> String {
    let date = DateTime::parse_from_rfc3339(raw.as_str().unwrap_or_default());
    date.map(|date| date.with_timezone(&Local).format("%Y-%m-%d").to_string()).unwrap_or_default()
}

fn day(date: NaiveDate, today: NaiveDate) -> String {
    match today.signed_duration_since(date).num_days() {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        days @ 2..=6 => format!("{days} days ago"),
        _ => date.format("%Y-%m-%d").to_string(),
    }
}

// ---- Download Media ----

struct Browse(Wish, String);

impl Browse {
    fn section(&self, screen: &Value, index: usize, item: &Value, view: &mut View) -> Option<Value> {
        let media = &screen["media"];
        let many = kit::array(&media["items"]).len() > 1;
        let (kind, icon) = match text(item, "type") {
            "video" => ("Video", "🎬"),
            "audio" => ("Audio", "🎵"),
            _ => ("Image", "🖼️"),
        };
        let mut rows = vec![];
        let none = [Value::Null];
        // Pictures come in one version only.
        let variants = if kind == "Image" { &none } else { kit::array(&item["variants"]) };
        for (number, variant) in variants.iter().enumerate() {
            let choice = if kind == "Image" { json!({"item": item["id"]}) } else { json!({"variant": variant["id"]}) };
            let (title, subtitle) = if kind == "Image" {
                let only = &item["variants"][0];
                ("Original", joined(&[size(item), bytes(&only["bytes"]), text(only, "container").to_uppercase()]))
            } else {
                let preview = if variant["preview"] == true { "Preview only" } else { "" };
                (text(variant, "quality"), joined(&[text(variant, "container").to_uppercase(), bytes(&variant["bytes"]), preview.to_owned()]))
            };
            let mut ids = vec![view.action("Download", "download", choice.clone())];
            if let Some(path) = screen["saved"].as_str() {
                ids.push(view.action("Show File", "reveal", path));
                ids.push(view.action("Copy File", "copy-file", path));
            }
            ids.push(view.action("Copy Download URL", "copy-links", choice));
            kit::key(view, &["cmd", "shift"], "c");
            if many {
                ids.push(view.action("Download All", "download", json!({})));
                ids.push(view.action("Copy All Links", "copy-links", json!({})));
            }
            ids.push(view.action("Open Original", "open", text(media, "url")));
            kit::key(view, &["cmd"], "o");
            ids.push(kit::refresh(view));
            let mut row = kit::row(&format!("{index}-{number}"), title, &subtitle, icon, &[], ids);
            let picture = text(item, "picture");
            let markdown = if picture.is_empty() { String::new() } else { format!("![Preview]({picture})") };
            let fps = variant["fps"].as_f64().map(|fps| format!("{fps} fps")).unwrap_or_default();
            let cost = media["cost"].as_u64().map(|n| kit::count(n as usize, "credit")).unwrap_or_default();
            kit::aside(&mut row, &markdown, vec![
                kit::label(ASIDE, "Title", text(media, "title")),
                kit::label(ASIDE, "Author", text(media, "author")),
                kit::label(ASIDE, "Album", text(media, "album")),
                kit::label(ASIDE, "Platform", text(media, "platform")),
                kit::label(ASIDE, "Duration", &duration(&item["duration"])),
                kit::label(ASIDE, "Frame Rate", &fps),
                kit::label(ASIDE, "Audio", if kind == "Video" && item["silent"] == true { "None" } else { "" }),
                kit::label(ASIDE, "Size", if kind == "Image" { size(item) } else { String::new() }.as_str()),
                kit::label(ASIDE, "Lookup Cost", &cost),
                kit::label(ASIDE, "Posted", &posted(&media["posted"])),
                kit::link(ASIDE, "Original", text(media, "url"), text(media, "url")),
            ]);
            rows.push(row);
        }
        let title = if many { format!("{}. {kind}", index + 1) } else { kind.to_owned() };
        (!rows.is_empty()).then(|| kit::section(&title, &duration(&item["duration"]), rows))
    }
}

impl App for Browse {
    fn home(&self) -> Value {
        json!({"url": self.1})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let service = service(&self.0)?;
        let mut url = address(text(screen, "url"));
        if text(screen, "url").is_empty() {
            url = address(&kit::given_text(ctx, "host.selection.read").await);
            if url.is_none() {
                url = address(&kit::given_text(ctx, "host.clipboard.read").await);
            }
        }
        let Some(url) = url else { return Ok(()) };
        kit::set(screen, "url", url.as_str());
        kit::set(screen, "media", service.look_up(&url).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let items = kit::array(&screen["media"]["items"]);
        let sections: Vec<Value> = items.iter().enumerate().filter_map(|(index, item)| self.section(screen, index, item, view)).collect();
        let mut root = ui::node("List", json!({"searchBarPlaceholder": "Filter downloads", "isShowingDetail": !sections.is_empty()}), sections);
        if kit::array(&root["children"]).is_empty() {
            let known = screen["media"].is_object();
            let why = if known { "Tails found nothing it can download behind this link." } else { "Enter a link with the command, or select or copy one first." };
            root["children"] = json!([ui::empty("List.EmptyView", "Nothing to Download", why, &[kit::refresh(view)])]);
        }
        ("Download Media".into(), root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "copy-file" {
            let path = data.as_str().unwrap_or_default();
            ui::checked(ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?, "Tezbar could not copy the file")?;
            return Ok(After::Said("File Copied".into(), String::new()));
        }
        let until = Instant::now() + PATIENCE;
        let (service, folder) = (service(&self.0)?, folder(&self.0)?);
        let media = screen["media"].clone();
        let outputs = service.outputs(&media, &data, until).await?;
        if verb == "copy-links" {
            let links: Vec<&str> = outputs.iter().map(|output| text(output, "download_url")).collect();
            ui::checked(sdk::copy(ctx, &links.join("\n")).await?, "Tezbar could not write to the clipboard")?;
            return Ok(After::Said(format!("Copied {}", kit::count(links.len(), "Download Link")), "Each one works for about an hour.".into()));
        }
        // Several files of one post get a folder of their own.
        let title = text(&media, "title");
        let together = data.get("variant").or(data.get("item")).is_none() && outputs.len() > 1;
        let folder = if together { folder.join(files::safe_name(if title.is_empty() { text(&media, "platform") } else { title }).replace('.', "_")) } else { folder };
        let saved = service.save(&outputs, &folder, until).await;
        remember(ctx, &saved, text(screen, "url"), text(&media, "platform")).await?;
        if let Some(first) = saved.paths.first() {
            kit::set(screen, "saved", first.to_string_lossy());
        }
        outcome(&saved).map(|said| After::Said(said, folder.to_string_lossy().into_owned()))
    }
}

// ---- Download History ----

struct History;

impl App for History {
    fn home(&self) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let mut entries = kit::array(&sdk::read_store(ctx, HISTORY).await?["entries"]).to_vec();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry["at"].as_i64()));
        let entries = kit::blocking(move || {
            for entry in &mut entries {
                let there = Path::new(text(entry, "path")).is_file();
                kit::set(entry, "there", there);
            }
            Ok(entries)
        })
        .await?;
        kit::set(screen, "entries", entries);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let today = Local::now().date_naive();
        let mut groups: Vec<(String, Vec<Value>)> = vec![];
        for entry in kit::array(&screen["entries"]) {
            let at = DateTime::from_timestamp_millis(entry["at"].as_i64().unwrap_or(0)).unwrap_or_default().with_timezone(&Local);
            let path = Path::new(text(entry, "path"));
            let mut ids = vec![];
            if entry["there"] == true {
                ids.push(view.action("Show File", "reveal", text(entry, "path")));
                let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                if HARMLESS.contains(&ending.as_str()) {
                    ids.push(view.action("Open File", "open-file", text(entry, "path")));
                }
            }
            ids.push(kit::copy(view, "Copy URL", text(entry, "url"), "URL copied"));
            ids.push(view.action("Open Original", "open", text(entry, "url")));
            ids.push(view.action("Remove from History", "forget", text(entry, "id")));
            kit::key(view, &["ctrl"], "x");
            ids.push(view.action("Clear All History", "clear", Value::Null));
            kit::key(view, &["ctrl", "shift"], "x");
            let icon = if entry["there"] == true { kit::tinted("raycast-checkmark", "raycast-green") } else { kit::tinted("raycast-circle", "raycast-secondary-text") };
            let time = at.format("%H:%M").to_string();
            let row = kit::row(text(entry, "id"), &name(path), text(entry, "platform"), icon, &[if entry["there"] == true { "" } else { "File moved or deleted" }, &time], ids);
            let label = day(at.date_naive(), today);
            match groups.last_mut().filter(|(title, _)| *title == label) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((label, vec![row])),
            }
        }
        let mut sections: Vec<Value> = groups.into_iter().map(|(title, rows)| kit::section(&title, "", rows)).collect();
        if sections.is_empty() {
            sections.push(ui::empty("List.EmptyView", "No Downloads Yet", "Files you download with this extension are listed here.", &[]));
        }
        ("Download History".into(), ui::node("List", json!({"searchBarPlaceholder": "Search download history"}), sections))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb == "clear" {
            if !kit::confirm(ctx, "Clear the download history?", "Only the list is emptied. The downloaded files stay where they are.", "Clear").await? {
                return Ok(After::Stay);
            }
            kit::change(ctx, HISTORY, |store| {
                *store = json!({"entries": []});
                Ok(())
            })
            .await?;
            return Ok(After::Changed("History Cleared".into(), String::new()));
        }
        kit::change(ctx, HISTORY, move |store| {
            if let Some(entries) = store["entries"].as_array_mut() {
                entries.retain(|entry| entry["id"] != data);
            }
            Ok(())
        })
        .await?;
        Ok(After::Changed("Entry Removed".into(), String::new()))
    }
}

// ---- Menu bar ----

/// The balance and a few quick actions.
pub struct Credits;

impl tray::Source for Credits {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Tails";
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(_: &ExtensionContext, wish: &Wish) -> Result<Menu, String> {
        let balance = match service(wish) {
            Ok(service) => service.credits().await,
            Err(fault) => Err(fault),
        };
        let mut menu;
        match balance {
            Ok(credits) => {
                let said = format!("{} available", kit::count(credits as usize, "credit"));
                menu = Menu::named(&format!("Tails: {said}"));
                menu.action(&said, json!({"do": "dashboard"}));
            }
            Err(fault) => {
                menu = Menu::named(&format!("Tails: {}", fault.title));
                menu.label(&fault.message);
            }
        }
        menu.separator();
        menu.action("Download from Clipboard", json!({"do": "download"}));
        menu.command("Download History", "download-history");
        menu.action("Open Tails Dashboard", json!({"do": "dashboard"}));
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, wish: &Wish, data: &Value) -> Result<(), String> {
        if data["do"] != "download" {
            let own = text(&wish.preferences, "instance");
            return ui::open_url(ctx, if own.is_empty() { service::HOME } else { own }).await.map(|_| ());
        }
        let Some(url) = address(&kit::given_text(ctx, "host.clipboard.read").await) else {
            return tell(ctx, "Nothing to Download", "The clipboard does not hold a link.").await;
        };
        // A click has to be answered soon, so the download goes on by itself.
        let (background, wish) = (ctx.clone(), wish.clone());
        ctx.spawn(async move {
            let (title, body) = match quick(&background, &wish, &url).await {
                Ok(said) => ("Tails".to_owned(), said),
                Err(fault) => (fault.title, fault.message),
            };
            let _ = tell(&background, &title, &body).await;
            tray::wake();
        })
    }
}

async fn tell(ctx: &ExtensionContext, title: &str, body: &str) -> Result<(), String> {
    let request = json!({"id": kit::unique(), "title": title, "body": body});
    ui::checked(ctx.host("host.notifications.show", request).await?, "Tezbar could not show a notification").map(|_| ())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let wish = wish(payload);
    let runs = op == "extension:run-command";
    if runs && command != "menu-bar" {
        // A running menu gets a changed key; a failure there does not concern this command.
        let _ = tray::follow(ctx, wish.clone()).await;
    }
    let given = text(&payload["argumentValues"], "url").trim();
    match command {
        "download-media" => kit::serve(&Browse(wish, given.to_owned()), ctx, op, payload, state).await,
        "download-history" => kit::serve(&History, ctx, op, payload, state).await,
        _ if !runs => Ok(sdk::unchanged()),
        "menu-bar" => tray::enable::<Credits>(ctx, wish).await,
        _ => {
            let url = if given.is_empty() { address(&kit::given_text(ctx, "host.clipboard.read").await) } else { address(given) };
            let Some(url) = url else { return Ok(sdk::no_view("Copy a link first")) };
            Ok(sdk::no_view(&quick(ctx, &wish, &url).await?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_texts() {
        assert_eq!([bytes(&json!(0)), bytes(&json!(900)), bytes(&json!(1536)), bytes(&json!(5_368_709_120_u64))], ["", "900 B", "1.5 KB", "5.0 GB"]);
        assert_eq!([duration(&json!(65.4)), duration(&json!(3600)), duration(&json!(null)), duration(&json!(-1))], ["1:05", "60:00", "", ""]);
        assert_eq!(size(&json!({"width": 4, "height": 3})), "4×3");
        assert_eq!(size(&json!({"width": 4})), "");
    }

    #[test]
    fn days_have_names() {
        let date = |day| NaiveDate::from_ymd_opt(2026, 3, day).unwrap();
        assert_eq!([1, 2, 5, 12, 13].map(|d| day(date(d), date(12))), ["2026-03-01", "2026-03-02", "2026-03-05", "Today", "Today"]);
        assert_eq!([11, 10, 6].map(|d| day(date(d), date(12))), ["Yesterday", "2 days ago", "6 days ago"]);
    }

    #[test]
    fn only_a_link_alone_counts() {
        assert_eq!(address(" https://youtu.be/x \n").as_deref(), Some("https://youtu.be/x"));
        for other in ["", "see https://youtu.be/x", "ftp://a.example/x", "привет", "javascript:alert(1)"] {
            assert_eq!(address(other), None, "{other}");
        }
    }

    #[test]
    fn a_missing_file_is_reported() {
        let one = PathBuf::from("/srv/a.mp4");
        let saved = |paths: Vec<PathBuf>, failed| Saved { paths, failed, why: "Why".into() };
        assert_eq!(outcome(&saved(vec![one.clone()], 0)).unwrap(), "Downloaded a.mp4");
        assert_eq!(outcome(&saved(vec![one.clone(), one.clone()], 0)).unwrap(), "Downloaded 2 files");
        assert_eq!(outcome(&saved(vec![one], 2)).unwrap_err().title, "Downloaded a.mp4, 2 Failed");
        assert_eq!(outcome(&saved(vec![], 1)).unwrap_err().title, "Download Failed");
    }
}
