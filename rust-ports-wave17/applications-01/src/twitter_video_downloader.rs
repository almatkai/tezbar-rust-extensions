//! Media of a post on X. The public API of vxTwitter names the files, the files come from X itself.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const PART: u64 = 8 * 1024 * 1024;
/// For a server that sends the whole file at once.
const WHOLE: usize = 64 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(270);

#[derive(Debug, PartialEq)]
struct Post {
    user: String,
    id: String,
}

/// The post behind a link such as `https://x.com/name/status/123?s=20`.
fn post(raw: &str) -> Option<Post> {
    let raw = raw.trim();
    if raw.len() > 2000 {
        return None;
    }
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = url::Url::parse(&full).ok()?;
    let host = url.host_str()?;
    let host = host.strip_prefix("www.").or_else(|| host.strip_prefix("mobile.")).unwrap_or(host);
    if !matches!(url.scheme(), "https" | "http") || !matches!(host, "x.com" | "twitter.com") {
        return None;
    }
    let parts: Vec<&str> = url.path_segments()?.collect();
    let (user, id) = match parts.as_slice() {
        ["i", "web", "status", id, ..] => ("i", *id),
        [user, "status" | "statuses", id, ..] => (*user, *id),
        _ => return None,
    };
    let named = (1..=15).contains(&user.len()) && user.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let numbered = (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    (named && numbered).then(|| Post { user: user.into(), id: id.into() })
}

#[derive(Debug, PartialEq)]
struct Media {
    url: String,
    extension: String,
}

/// The files to load, images in their original size.
fn media(answer: &Value, wanted: &str, all: bool) -> Vec<Media> {
    let mut found = vec![];
    for item in kit::array(&answer["media_extended"]) {
        let image = item["type"] == "image";
        if (wanted == "images" && !image) || (wanted == "videos" && image) {
            continue;
        }
        let Ok(mut url) = url::Url::parse(text(item, "url")) else { continue };
        if url.scheme() != "https" {
            continue;
        }
        let path = url.path().to_owned();
        let known: &[&str] = if image { &["jpg", "jpeg", "png", "webp", "gif"] } else { &["mp4", "mov", "webm"] };
        let given = path.rsplit_once('.').map(|(stem, extension)| (stem, extension.to_ascii_lowercase()));
        let given = given.filter(|(_, extension)| known.contains(&extension.as_str()));
        let extension = given.as_ref().map_or(known[0], |(_, extension)| extension).to_owned();
        if let (true, Some((stem, _)), Some("pbs.twimg.com")) = (image, &given, url.host_str()) {
            url.set_path(stem);
            url.set_query(Some(&format!("format={extension}&name=orig")));
        }
        found.push(Media { url: url.into(), extension });
    }
    found.truncate(if all { 20 } else { 1 });
    found
}

/// A name every system accepts, without the extension.
fn file_name(template: &str, post: &Post, date: &str, index: usize, several: bool) -> String {
    let template = if template.trim().is_empty() { "{username}_{tweetId}" } else { template.trim() };
    let number = (index + 1).to_string();
    let mut name = template.replace("{username}", &post.user).replace("{tweetId}", &post.id).replace("{date}", date).replace("{index}", &number);
    name = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(200).collect();
    let mut name = name.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_owned();
    if name.is_empty() {
        name = post.id.clone();
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if device {
        name.insert(0, '_');
    }
    if several && !template.contains("{index}") {
        name = format!("{name}_{number}");
    }
    name
}

fn folder(preference: &str) -> Result<PathBuf, String> {
    let raw = preference.trim();
    let home = dirs::home_dir();
    let path = match raw.strip_prefix('~') {
        _ if raw.is_empty() => dirs::download_dir().or_else(|| Some(home?.join("Downloads"))),
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => home.map(|home| home.join(rest.trim_start_matches(['/', '\\']))),
        _ => Some(PathBuf::from(raw)),
    };
    path.filter(|path| path.is_absolute()).ok_or_else(|| "The download folder in the settings is not a full path".into())
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Saving the file was interrupted")?
}

fn fresh(folder: &Path) -> std::io::Result<NamedTempFile> {
    std::fs::create_dir_all(folder)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tezbar-").suffix(".part");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o644));
    }
    builder.tempfile_in(folder)
}

/// Gives the finished file its name. An existing file is never replaced.
fn settle(mut file: NamedTempFile, folder: &Path, name: &str, extension: &str) -> Result<PathBuf, String> {
    file.as_file().sync_all().map_err(|_| "The file could not be saved")?;
    for copy in 1..1000 {
        let number = if copy == 1 { String::new() } else { format!(" ({copy})") };
        let path = folder.join(format!("{name}{number}.{extension}"));
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => file = error.file,
            Err(_) => return Err("The file could not be saved under its name".into()),
        }
    }
    Err("The folder already has too many files with this name".into())
}

/// Loads a file in parts, so that its size does not matter for the memory.
async fn fetch(url: &str, folder: &Path, began: Instant) -> Result<NamedTempFile, String> {
    let place = folder.to_owned();
    let mut file = blocking(move || fresh(&place).map_err(|_| "Tezbar cannot write into the download folder. Check it in the settings.".into())).await?;
    let mut done = 0u64;
    loop {
        if began.elapsed() > TIME {
            return Err("The download took too long and was stopped".into());
        }
        let range = format!("bytes={done}-{}", done + PART - 1);
        let reply = Request::get(url).follow().header("Range", range).limit(WHOLE).timeout(90).send().await?;
        let kind = reply.header("content-type").unwrap_or_default().to_ascii_lowercase();
        if !reply.ok() {
            return Err(format!("X answered with HTTP {}", reply.status));
        }
        if !["video/", "image/", "application/octet-stream", "binary/"].iter().any(|start| kind.starts_with(start)) {
            return Err("X sent something that is not a picture or a video".into());
        }
        let total = match reply.status {
            206 => {
                let range = reply.header("content-range").unwrap_or_default().trim_start_matches("bytes ").to_owned();
                let (span, total) = range.split_once('/').ok_or("X sent a part of the file without its place")?;
                if span.split('-').next().and_then(|start| start.parse().ok()) != Some(done) {
                    return Err("X sent the wrong part of the file".into());
                }
                Some(total.parse::<u64>().map_err(|_| "X did not tell the size of the file")?)
            }
            _ if done == 0 => None,
            _ => return Err("X stopped sending the file in parts".into()),
        };
        let size = reply.body.len() as u64;
        if size == 0 {
            return Err("X sent an empty file".into());
        }
        file = blocking(move || {
            file.write_all(&reply.body).map_err(|_| "The file could not be written. Is the disk full?")?;
            Ok(file)
        })
        .await?;
        done += size;
        if total.is_none_or(|total| done >= total) {
            return Ok(file);
        }
    }
}

/// Loads everything the settings ask for: saved paths and what failed.
async fn save(link: &Post, preferences: &Value) -> Result<(Vec<PathBuf>, Vec<String>), Fault> {
    let began = Instant::now();
    let url = format!("https://api.vxtwitter.com/{}/status/{}", link.user, link.id);
    let reply = kit::read(|| Request::get(&url)).await?;
    if reply.status == 404 {
        return Err(Fault::titled("Post Not Found", "The post was deleted, is private, or the link is wrong."));
    }
    let answer = kit::judge(reply, "The service that looks up posts")?;
    let wanted = text(preferences, "mediaTypes");
    let files = media(&answer, wanted, preferences["downloadAllMedia"] != false);
    if files.is_empty() {
        let any = !kit::array(&answer["media_extended"]).is_empty();
        let message = if any { "The settings leave out the kind of media this post has." } else { "This post has no pictures or videos." };
        return Err(Fault::titled("Nothing to Download", message));
    }
    // A link of the form x.com/i/status/… does not tell the author.
    let author = Some(text(&answer, "user_screen_name")).filter(|name| link.user == "i" && !name.is_empty()).unwrap_or(&link.user);
    let named = Post { user: author.to_owned(), id: link.id.clone() };
    let time = answer["date_epoch"].as_i64().and_then(|seconds| DateTime::from_timestamp(seconds, 0)).unwrap_or_else(Utc::now);
    let date = time.format("%Y-%m-%d").to_string();
    let folder = folder(text(preferences, "downloadFolder"))?;
    let (mut saved, mut failed) = (vec![], vec![]);
    let several = files.len() > 1;
    for (index, file) in files.into_iter().enumerate() {
        let name = file_name(text(preferences, "filenameTemplate"), &named, &date, index, several);
        let place = folder.clone();
        let result = match fetch(&file.url, &folder, began).await {
            Ok(part) => blocking(move || settle(part, &place, &name, &file.extension)).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(path) => saved.push(path),
            Err(error) => failed.push(format!("File {}: {error}", index + 1)),
        }
    }
    if saved.is_empty() {
        return Err(Fault::titled("Download Failed", failed.join("\n")));
    }
    Ok((saved, failed))
}

async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    Ok(reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned())
}

fn files(count: usize) -> String {
    if count == 1 { "1 file".into() } else { format!("{count} files") }
}

struct Downloader;

impl App for Downloader {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "form", "values": {"url": ui::clean_line(text(&payload["argumentValues"], "url"), 2000)}, "preferences": payload["preferences"]})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "form" && text(&screen["values"], "url").is_empty() {
            // Only a help: without the clipboard the link is typed.
            let copied = clipboard(ctx).await.unwrap_or_default();
            if post(&copied).is_some() {
                screen["values"]["url"] = json!(copied.trim());
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" {
            let submit = view.submit("Download Media", "download", Value::Null);
            let settings = view.action("Open Settings", "settings", Value::Null);
            let fields = vec![
                kit::field("TextField", "url", "Link of the Post", screen, json!(""), json!({"placeholder": "https://x.com/name/status/123", "required": true})),
                kit::describe("", "The files are saved to the folder from the settings. Large videos take a while."),
            ];
            return Page::new("Download Media", kit::form(fields, vec![submit, settings]));
        }
        let paths: Vec<&str> = kit::array(&screen["paths"]).iter().filter_map(Value::as_str).collect();
        let mut rows: Vec<Value> = paths
            .iter()
            .map(|path| {
                let place = Path::new(path);
                let name = place.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let folder = place.parent().map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default();
                let mut actions = vec![view.action("Open File", "file", *path), view.action("Copy File", "files", json!([path]))];
                if paths.len() > 1 {
                    actions.push(view.action("Copy All Files", "files", json!(paths)));
                }
                actions.push(view.action("Show in Folder", "reveal", *path));
                actions.push(view.action("Open Download Folder", "file", folder.as_str()));
                actions.push(view.action("Open Settings", "settings", Value::Null));
                Row { id: path, title: &name, subtitle: &folder, icon: kit::icon("checkmark", "green"), actions, ..Row::default() }.build()
            })
            .collect();
        for failure in kit::array(&screen["failed"]).iter().filter_map(Value::as_str) {
            let actions = vec![view.action("Open Settings", "settings", Value::Null)];
            rows.push(Row { id: failure, title: failure, icon: kit::icon("warning", "orange"), actions, ..Row::default() }.build());
        }
        Page::new(format!("Saved {}", files(paths.len())), kit::list(rows, json!({"searchBarPlaceholder": "Saved files"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "download" => {
                let Some(link) = post(text(&payload["formValues"], "url")) else {
                    return Err(kit::invalid(screen, payload, &[("url", "This is not the link of a post on X or Twitter".into())]));
                };
                kit::typed(screen, payload);
                let (saved, failed) = save(&link, &payload["preferences"]).await?;
                let paths: Vec<_> = saved.iter().map(|path| path.to_string_lossy()).collect();
                Ok(After::Push(json!({"kind": "done", "paths": paths, "failed": failed})))
            }
            "file" => {
                ui::checked(sdk::open(ctx, data.as_str().unwrap_or_default()).await?, "No program could open this")?;
                Ok(After::Stay)
            }
            "files" => {
                ui::checked(ctx.host("host.clipboard.writeFiles", json!({"paths": data})).await?, "Tezbar could not copy the file")?;
                Ok(After::Said("Copied".into(), files(kit::array(&data).len())))
            }
            "reveal" => {
                ui::checked(ctx.host("host.shell.reveal", json!({"path": data})).await?, "The folder could not be opened")?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "index" {
        return kit::serve(&Downloader, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let copied = clipboard(ctx).await?;
    let link = post(&copied).ok_or("The clipboard has no link of a post on X or Twitter. Copy one and try again.")?;
    let (saved, failed) = save(&link, &payload["preferences"]).await?;
    let lost = if failed.is_empty() { String::new() } else { format!(", {} failed", failed.len()) };
    Ok(sdk::no_view(&format!("Saved {}{lost}", files(saved.len()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(user: &str, id: &str) -> Post {
        Post { user: user.into(), id: id.into() }
    }

    #[test]
    fn links_of_posts() {
        for link in ["https://x.com/jack/status/20", " x.com/jack/status/20?s=20 ", "http://mobile.twitter.com/jack/statuses/20/photo/1", "https://www.twitter.com/jack/status/20#a"] {
            assert_eq!(post(link), Some(named("jack", "20")), "{link}");
        }
        assert_eq!(post("https://x.com/i/web/status/20"), Some(named("i", "20")));
        for bad in ["", "привет 👍", "https://x.com/jack", "https://x.com/jack/status/", "https://x.com/jack/status/20a", "https://evil.example/jack/status/20", "https://x.com.evil.example/jack/status/20", "https://x.com/я/status/20", "ftp://x.com/jack/status/20"] {
            assert_eq!(post(bad), None, "{bad}");
        }
    }

    #[test]
    fn media_is_chosen_by_kind() {
        let answer = json!({"media_extended": [
            {"type": "image", "url": "https://pbs.twimg.com/media/A.png?x=1"},
            {"type": "video", "url": "https://video.twimg.com/v/a.mp4?tag=12"},
            {"type": "gif", "url": "https://video.twimg.com/g/b.mp4"},
            {"type": "image", "url": "http://pbs.twimg.com/media/B.png"}, {"type": "image"}, 5,
        ]});
        let urls = |wanted, all| media(&answer, wanted, all).into_iter().map(|m| m.url).collect::<Vec<_>>();
        assert_eq!(urls("images", true), ["https://pbs.twimg.com/media/A?format=png&name=orig"]);
        assert_eq!(urls("videos", true).len(), 2);
        assert_eq!(urls("all", true).len(), 3);
        assert_eq!(urls("all", false).len(), 1);
        assert!(media(&json!("no"), "all", true).is_empty());
    }

    #[test]
    fn names_are_safe() {
        let post = named("jack", "20");
        let name = |template: &str, several| file_name(template, &post, "2027-01-02", 1, several);
        assert_eq!(name("", false), "jack_20");
        assert_eq!(name("{username}_{tweetId}", true), "jack_20_2");
        assert_eq!(name("{date} {index}", true), "2027-01-02 2");
        assert_eq!(name("../a/b:c", false), "_a_b_c");
        assert_eq!((name("con", false), name("COM1.x", false), name("..", false)), ("_con".into(), "_COM1.x".into(), "20".into()));
        assert_eq!(name(&"я".repeat(500), false).chars().count(), 200);
    }

    #[test]
    fn files_are_never_replaced() {
        let place = tempfile::tempdir().unwrap();
        let write = |body: &[u8]| {
            let mut file = fresh(place.path()).unwrap();
            file.write_all(body).unwrap();
            settle(file, place.path(), "a", "jpg").unwrap()
        };
        let (first, second) = (write(b"1"), write(b"2"));
        assert_eq!(second.file_name().unwrap(), "a (2).jpg");
        assert_eq!(std::fs::read(first).unwrap(), b"1");
        assert_eq!(std::fs::read_dir(place.path()).unwrap().count(), 2);
        assert!(folder("Downloads").is_err() && folder("~").is_ok());
    }
}
