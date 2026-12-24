//! Helpers that several picture extensions need: host calls, saved data, image files, wallpaper.
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, DynamicImage, ImageReader};
use serde_json::{json, Value};
use std::{
    collections::hash_map::DefaultHasher,
    future::Future,
    hash::{Hash, Hasher},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, SystemTime},
};
use tempfile::{NamedTempFile, TempPath};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const LARGEST_FILE: u64 = 120 * 1024 * 1024;
/// More saved previews than this are thrown away together.
const MOST_PREVIEWS: usize = 3000;

pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Actions that mean the same in every extension.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "reveal" => reveal(ctx, text).await,
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .map(|_| sdk::unchanged()),
        _ => return None,
    })
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    if !Path::new(path).exists() {
        return Err("That file no longer exists".into());
    }
    let reply = ctx.host("host.shell.reveal", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not show that file")?;
    Ok(sdk::unchanged())
}

/// The empty view of a failed or empty screen. Adds Refresh, and Open Settings when the reason
/// is something the user can set.
pub fn nothing(view: &mut View, grid: bool, heading: &str, reason: &str, extra: Vec<String>) -> Value {
    let mut ids = extra;
    if reason.contains("extension settings") {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    ui::empty(if grid { "Grid.EmptyView" } else { "List.EmptyView" }, heading, reason, &ids)
}

/// Metadata rows; the ones without text are left out. `kind` is `Detail` or `List.Item.Detail`.
pub fn labels(kind: &str, rows: &[(&str, String)]) -> Value {
    let rows = rows
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(title, text)| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
        .collect();
    ui::node(&format!("{kind}.Metadata"), json!({}), rows)
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// "5 min ago", "in 3 days".
pub fn relative(then: i64, now: i64) -> String {
    let seconds = then.saturating_sub(now).unsigned_abs();
    let (count, unit) = match seconds {
        0..=59 => return "just now".into(),
        60..=3599 => (seconds / 60, "min"),
        3600..=86_399 => (seconds / 3600, "h"),
        86_400..=2_591_999 => (seconds / 86_400, "day"),
        2_592_000..=31_535_999 => (seconds / 2_592_000, "month"),
        _ => (seconds / 31_536_000, "year"),
    };
    let plural = if count == 1 || unit.len() < 3 || unit == "min" { "" } else { "s" };
    if then > now { format!("in {count} {unit}{plural}") } else { format!("{count} {unit}{plural} ago") }
}

pub struct Cached {
    pub data: Value,
    /// Why older data is shown, when it is.
    pub note: Option<String>,
}

/// Data saved for `max_age` seconds. When the service fails, older saved data is better than none.
pub async fn cached<F>(ctx: &ExtensionContext, name: &str, max_age: i64, force: bool, fetch: F) -> Result<Cached, String>
where
    F: Future<Output = Result<Value, String>>,
{
    let path = ctx.paths.data_dir.join("saved").join(format!("{name}.json"));
    let from = path.clone();
    let saved: Option<Value> = blocking(move || Ok(std::fs::read(from).ok().and_then(|raw| serde_json::from_slice(&raw).ok())))
        .await?
        .filter(|saved: &Value| saved["at"].is_i64());
    let age = saved.as_ref().map(|saved| now() - saved["at"].as_i64().unwrap_or_default());
    if let Some(mut saved) = saved.clone().filter(|_| !force && age.is_some_and(|age| (0..max_age).contains(&age))) {
        return Ok(Cached { data: saved["data"].take(), note: None });
    }
    match fetch.await {
        Ok(data) => {
            let bytes = serde_json::to_vec(&json!({"at": now(), "data": data})).map_err(|e| e.to_string())?;
            // A full disk must not hide data that has arrived.
            let _ = blocking(move || write(&path, &bytes)).await;
            Ok(Cached { data, note: None })
        }
        Err(reason) => match saved {
            Some(mut saved) => {
                let when = relative(saved["at"].as_i64().unwrap_or_default(), now());
                Ok(Cached { data: saved["data"].take(), note: Some(format!("Saved {when}. {reason}")) })
            }
            None => Err(reason),
        },
    }
}

/// Replaces a private file in one step.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("Invalid path")?;
    let save = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(bytes)?;
        temp.persist(path)?;
        Ok(())
    };
    save().map_err(|error| format!("Could not save the file: {error}"))
}

/// Runs file and image work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

/// A random whole number below `below`; 0 when there is nothing to choose from.
pub fn random(below: usize) -> usize {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    if below == 0 { 0 } else { (u64::from_le_bytes(bytes) % below as u64) as usize }
}

// ---------------------------------------------------------------- files and folders

pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().unwrap_or_default();
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
}

#[cfg(feature = "fixture-network")]
fn downloads() -> Result<PathBuf, String> {
    let folder = std::env::var_os("TEZBAR_W14_DOWNLOADS").ok_or("The test gave no download folder")?;
    Ok(PathBuf::from(folder))
}

#[cfg(not(feature = "fixture-network"))]
fn downloads() -> Result<PathBuf, String> {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .ok_or_else(|| "Could not find your Downloads folder. Choose a folder in the extension settings.".into())
}

/// The folder from a preference, created when missing. Empty or `~/Downloads` is the real
/// Downloads folder, which the user may have moved.
pub fn save_folder(preference: &str) -> Result<PathBuf, String> {
    let folder = match preference.trim() {
        "" | "~/Downloads" => downloads()?,
        other => expand_home(other),
    };
    if !folder.is_absolute() {
        return Err("Choose a full folder path in the extension settings.".into());
    }
    std::fs::create_dir_all(&folder).map_err(|error| format!("Could not use the download folder: {error}"))?;
    Ok(folder)
}

/// Turns any text into one plain file name without an extension.
pub fn safe_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        // Bidirectional and zero-width marks can disguise a name.
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .map(|c| if "<>:\"|?*/\\".contains(c) { '_' } else { c })
        .collect();
    let cleaned = ui::bounded(&cleaned, 120);
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let device = cleaned.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |prefix: &str| device.strip_prefix(prefix).is_some_and(|rest| rest.chars().count() == 1);
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return format!("_{cleaned}");
    }
    if cleaned.is_empty() { "image".into() } else { cleaned.to_owned() }
}

/// Moves a finished temporary file into `dir` under the first free name; never replaces a file.
pub fn place(mut temp: TempPath, dir: &Path, stem: &str, extension: &str) -> Result<PathBuf, String> {
    for attempt in 0..1000 {
        let suffix = if attempt == 0 { String::new() } else { format!("_{attempt}") };
        let target = dir.join(format!("{stem}{suffix}.{extension}"));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(format!("Could not save the file: {}", error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

// ---------------------------------------------------------------- images

/// The usual extension for the picture format, from its first bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    let brand = bytes.get(4..12).unwrap_or_default();
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "tiff",
        [b'B', b'M', ..] => "bmp",
        _ if brand.starts_with(b"ftypavi") => "avif",
        _ if [&b"ftypheic"[..], b"ftypheix", b"ftypmif1"].contains(&brand) => "heic",
        _ => {
            let start = String::from_utf8_lossy(bytes.get(..bytes.len().min(400)).unwrap_or_default()).to_lowercase();
            let markup = start.trim_start().starts_with("<svg") || start.trim_start().starts_with("<?xml");
            return (markup && start.contains("<svg")).then_some("svg");
        }
    })
}

/// Downloads a picture and checks that it is one.
pub async fn picture(url: &str) -> Result<Vec<u8>, String> {
    let reply = web::Request::get(url).follow().allow_http().limit(40 * 1024 * 1024).timeout(30).send().await?.success()?;
    if sniff(&reply.body).is_none() {
        return Err("That address did not return a picture".into());
    }
    Ok(reply.body)
}

/// Decodes a picture with bounds on its size.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(24_000);
    limits.max_image_height = Some(24_000);
    reader.limits(limits);
    reader.decode().map_err(|_| "This picture is damaged or its format is not supported".into())
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|_| "That picture no longer exists")?.len();
    if size > LARGEST_FILE {
        return Err("That picture is too large".into());
    }
    std::fs::read(path).map_err(|_| "That picture could not be read".into())
}

pub fn jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&image.to_rgb8())
        .map_err(|_| "Could not prepare the picture")?;
    Ok(out)
}

pub fn png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(vec![]);
    image.write_to(&mut out, image::ImageFormat::Png).map_err(|_| "Could not prepare the picture")?;
    Ok(out.into_inner())
}

pub fn data_uri(jpeg: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg))
}

/// A small copy of a picture file for the grid, kept until the file changes. The app cannot
/// read pictures outside the extension's folder itself.
pub fn preview(cache: &Path, path: &Path, side: u32) -> Result<String, String> {
    let info = std::fs::metadata(path).map_err(|_| "That picture no longer exists")?;
    let changed = info.modified().ok().and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
    let mut hasher = DefaultHasher::new();
    (path, info.len(), changed.map(|d| d.as_millis()), side).hash(&mut hasher);
    let file = cache.join(format!("{:016x}.jpg", hasher.finish()));
    if let Ok(saved) = std::fs::read(&file) {
        return Ok(data_uri(&saved));
    }
    let image = decode(&readable(path)?)?;
    let small = if image.width() > side || image.height() > side { image.thumbnail(side, side) } else { image };
    let bytes = jpeg(&small, 72)?;
    let _ = write(&file, &bytes);
    Ok(data_uri(&bytes))
}

/// The bytes of a picture in a format this program can decode.
#[cfg(target_os = "macos")]
fn readable(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = read(path)?;
    if !matches!(sniff(&bytes), Some("heic" | "avif")) {
        return Ok(bytes);
    }
    let out = tempfile::Builder::new().suffix(".jpg").tempfile().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/sips"))
        .args(["-s", "format", "jpeg"])
        .arg(path)
        .arg("--out")
        .arg(out.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "macOS could not convert that picture")?;
    for _ in 0..200 {
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            return read(out.path());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("Converting that picture took too long".into())
}

#[cfg(not(target_os = "macos"))]
fn readable(path: &Path) -> Result<Vec<u8>, String> {
    read(path)
}

/// Previews for many files, on several threads. A file that cannot be decoded gives `None`.
pub async fn previews(ctx: &ExtensionContext, paths: Vec<PathBuf>, side: u32) -> Result<Vec<Option<String>>, String> {
    let cache = ctx.paths.data_dir.join("previews");
    blocking(move || {
        if std::fs::read_dir(&cache).is_ok_and(|entries| entries.count() > MOST_PREVIEWS) {
            let _ = std::fs::remove_dir_all(&cache);
        }
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 6));
        let next = AtomicUsize::new(0);
        let mut found = vec![None; paths.len()];
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        let mut done = vec![];
                        while let Some((at, path)) = Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|at| Some((at, paths.get(at)?))) {
                            done.push((at, preview(&cache, path, side).ok()));
                        }
                        done
                    })
                })
                .collect();
            for (at, image) in workers.into_iter().filter_map(|worker| worker.join().ok()).flatten() {
                if let Some(slot) = found.get_mut(at) {
                    *slot = image;
                }
            }
        });
        Ok(found)
    })
    .await
}

/// Puts a picture on the clipboard and returns the notice to show.
pub async fn copy_picture(ctx: &ExtensionContext, bytes: Vec<u8>) -> Result<&'static str, String> {
    let folder = ctx.paths.data_dir.join("clipboard");
    let (path, plain) = blocking(move || {
        let format = sniff(&bytes).ok_or("That is not a picture")?;
        let (bytes, format) = if format == "bmp" { (png(&decode(&bytes)?)?, "png") } else { (bytes, format) };
        let path = folder.join(format!("copied.{format}"));
        write(&path, &bytes)?;
        Ok((path, matches!(format, "png" | "jpg" | "gif" | "webp" | "tiff")))
    })
    .await?;
    if plain {
        let reply = ctx.host("host.clipboard.writeImage", json!({"path": path})).await?;
        ui::checked(reply, "Tezbar could not copy the picture")?;
        return Ok("Image copied");
    }
    let reply = ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?;
    ui::checked(reply, "Tezbar could not copy the picture")?;
    Ok("Image copied as a file")
}

/// Saves a downloaded picture in the user's folder under a free name.
pub async fn save_picture(folder: &str, name: &str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let (folder, stem) = (folder.to_owned(), safe_stem(name));
    blocking(move || {
        let extension = sniff(&bytes).ok_or("That is not a picture")?;
        let folder = save_folder(&folder)?;
        let mut temp = NamedTempFile::new_in(&folder).map_err(|e| format!("Could not save the file: {e}"))?;
        temp.write_all(&bytes).map_err(|e| format!("Could not save the file: {e}"))?;
        place(temp.into_temp_path(), &folder, &stem, extension)
    })
    .await
}

// ---------------------------------------------------------------- wallpaper

/// Sets the desktop picture. `pointer_only` limits it to the screen under the pointer on macOS.
pub async fn set_wallpaper(ctx: &ExtensionContext, path: &Path, pointer_only: bool) -> Result<(), String> {
    let (path, folder) = (path.to_owned(), ctx.paths.data_dir.join("wallpaper"));
    let ready = blocking(move || {
        let bytes = read(&path)?;
        let format = sniff(&bytes).ok_or("That file is not a picture")?;
        let native = matches!(format, "jpg" | "png" | "bmp") || (cfg!(target_os = "macos") && matches!(format, "heic" | "tiff" | "gif"));
        if native {
            return std::path::absolute(&path).map_err(|e| e.to_string());
        }
        // The system does not show other formats, so it gets a PNG copy that stays available.
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        let copy = folder.join(format!("{:016x}.png", hasher.finish()));
        if !copy.is_file() {
            write(&copy, &png(&decode(&bytes)?)?)?;
        }
        Ok(copy)
    })
    .await?;
    tokio::time::timeout(Duration::from_secs(20), apply(ready, pointer_only))
        .await
        .map_err(|_| "Changing the wallpaper took too long")?
}

/// Test builds only write down what they would have set.
#[cfg(feature = "fixture-network")]
async fn apply(path: PathBuf, pointer_only: bool) -> Result<(), String> {
    let log = std::env::var_os("TEZBAR_W14_WALLPAPER_LOG").ok_or("The test did not allow a wallpaper change")?;
    let line = json!({"path": path, "pointerOnly": pointer_only});
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

#[cfg(all(windows, not(feature = "fixture-network")))]
async fn apply(path: PathBuf, _pointer_only: bool) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER,
    };
    blocking(move || {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is a NUL-terminated path that outlives the call.
        let done = unsafe {
            SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, wide.as_mut_ptr().cast(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE)
        };
        if done == 0 { Err("Windows did not accept that wallpaper".into()) } else { Ok(()) }
    })
    .await
}

#[cfg(all(target_os = "macos", not(feature = "fixture-network")))]
async fn apply(path: PathBuf, pointer_only: bool) -> Result<(), String> {
    const SCRIPT: &str = r#"
        ObjC.import('AppKit');
        function run(argv) {
            const picture = $.NSURL.fileURLWithPath(argv[0]);
            const at = $.NSEvent.mouseLocation;
            const holds = s => at.x >= s.frame.origin.x && at.x < s.frame.origin.x + s.frame.size.width
                && at.y >= s.frame.origin.y && at.y < s.frame.origin.y + s.frame.size.height;
            const all = $.NSScreen.screens.js;
            const under = all.filter(holds);
            const chosen = argv[1] === 'pointer' && under.length ? under : all;
            for (const screen of chosen) {
                if (!$.NSWorkspace.sharedWorkspace.setDesktopImageURLForScreenOptionsError(picture, screen, $({}), null))
                    throw new Error('refused');
            }
        }"#;
    let status = tokio::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", SCRIPT])
        .arg(path)
        .arg(if pointer_only { "pointer" } else { "all" })
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|_| "macOS could not change the wallpaper")?;
    if status.success() { Ok(()) } else { Err("macOS did not accept that wallpaper".into()) }
}

#[cfg(all(not(windows), not(target_os = "macos"), not(feature = "fixture-network")))]
async fn apply(_path: PathBuf, _pointer_only: bool) -> Result<(), String> {
    Err("Changing the wallpaper is not supported on this system".into())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn hostile_names_become_plain_file_names() {
        for (raw, expected) in [
            ("../../Windows/evil", "_.._Windows_evil"),
            ("..", "image"),
            ("", "image"),
            ("con", "_con"),
            ("COM1.log", "_COM1.log"),
            ("command", "command"),
            ("a:b?", "a_b_"),
            ("закат 🌅. ", "закат 🌅"),
            ("photo\u{202e}gpj", "photogpj"),
        ] {
            assert_eq!(safe_stem(raw), expected, "{raw:?}");
        }
        assert!(safe_stem(&"ж".repeat(5000)).len() <= 120);
    }

    #[test]
    fn placing_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.png"), "old").unwrap();
        let temp = NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(temp.path(), "new").unwrap();
        let placed = place(temp.into_temp_path(), dir.path(), "a", "png").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a_1.png");
        assert_eq!(std::fs::read(dir.path().join("a.png")).unwrap(), b"old");
    }

    #[test]
    fn picture_formats_are_recognised_by_content() {
        let image = DynamicImage::new_rgb8(3, 2);
        assert_eq!(sniff(&png(&image).unwrap()), Some("png"));
        assert_eq!(sniff(&jpeg(&image, 80).unwrap()), Some("jpg"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(sniff(b"\0\0\0\x1cftypavif"), Some("avif"));
        assert_eq!(sniff(b"<?xml version='1.0'?><svg/>"), Some("svg"));
        for other in [&b""[..], b"<html>", b"hello", b"RIFF", "привет".as_bytes()] {
            assert_eq!(sniff(other), None);
        }
        assert!(decode(b"\x89PNG broken").is_err());
    }

    #[test]
    fn previews_are_small_and_follow_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (file, cache) = (dir.path().join("big.png"), dir.path().join("cache"));
        std::fs::write(&file, png(&DynamicImage::new_rgb8(900, 300)).unwrap()).unwrap();
        let uri = preview(&cache, &file, 90).unwrap();
        let bytes = STANDARD.decode(uri.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
        let small = decode(&bytes).unwrap();
        assert_eq!((small.width(), small.height()), (90, 30));
        assert_eq!(preview(&cache, &file, 90).unwrap(), uri);
        std::fs::write(&file, png(&DynamicImage::new_rgb8(20, 20)).unwrap()).unwrap();
        assert_ne!(preview(&cache, &file, 90).unwrap(), uri);
        std::fs::write(&file, "not a picture").unwrap();
        assert!(preview(&cache, &file, 90).is_err());
    }

    #[test]
    fn relative_times_read_naturally() {
        for (then, expected) in [
            (1000, "just now"),
            (1000 - 300, "5 min ago"),
            (1000 - 7200, "2 h ago"),
            (1000 - 86_400, "1 day ago"),
            (1000 + 3 * 86_400, "in 3 days"),
            (1000 - 400 * 86_400, "1 year ago"),
        ] {
            assert_eq!(relative(then, 1000), expected);
        }
        relative(i64::MIN, i64::MAX);
    }
}
