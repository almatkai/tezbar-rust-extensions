//! Smart Calendars: hands a text, a web address or a picture to the Mac app of that name, which
//! makes an event or reminder from it. The app is reached through its `smartcalendars://` addresses.
use crate::kit::{self, text, After, App, Fault, Page, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{tool, web};
use tokio::process::Command;

const STORE_PAGE: &str = "https://apps.apple.com/app/id6738797058";
const KINDS: [&str; 9] = ["jpg", "jpeg", "png", "gif", "bmp", "tiff", "tif", "webp", "heic"];
const TEXT_LIMIT: usize = 50_000;
const FILE_LIMIT: u64 = 60 * 1024 * 1024;
/// The address becomes an argument of the `open` program, and macOS allows 1 MB for all arguments.
const IMAGE_LIMIT: usize = 400_000;

fn target(kind: &str, content: &[u8]) -> String {
    format!("smartcalendars://{kind}{}", sdk::encode_component(&STANDARD.encode(content)))
}

async fn hand_over(ctx: &ExtensionContext, target: &str) -> Result<(), String> {
    kit::launch(ctx, target).await.map(|_| ()).map_err(|_| "Smart Calendars could not be opened. Install it from the App Store and open it once.".into())
}

fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|kind| KINDS.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}

/// A JPEG small enough for an address, made by the `sips` program of macOS.
async fn jpeg(source: &Path, folder: &Path) -> Result<Vec<u8>, String> {
    for (side, quality) in [("1600", "70"), ("1200", "55"), ("900", "45")] {
        let result = folder.join(format!("{side}.jpg"));
        let mut command = Command::new(tool::system("/usr/bin/sips"));
        command.args(["-s", "format", "jpeg", "-s", "formatOptions", quality, "--resampleHeightWidthMax", side]);
        command.arg(source).arg("--out").arg(&result).kill_on_drop(true);
        command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let done = tokio::time::timeout(std::time::Duration::from_secs(20), command.status()).await;
        if !done.is_ok_and(|status| status.is_ok_and(|status| status.success())) {
            return Err("This picture could not be read".into());
        }
        let bytes = tokio::fs::read(&result).await.map_err(|_| "This picture could not be converted")?;
        if bytes.len() <= IMAGE_LIMIT {
            return Ok(bytes);
        }
    }
    Err("This picture is too large. Cut out the part with the event and try again.".into())
}

async fn send_file(ctx: &ExtensionContext, path: &Path) -> Result<(), String> {
    let known = tokio::fs::metadata(path).await.map_err(|_| "This file cannot be read")?;
    if !known.is_file() || !is_picture(path) {
        return Err("Choose a picture: JPEG, PNG, GIF, BMP, TIFF, WebP or HEIC".into());
    }
    if known.len() > FILE_LIMIT {
        return Err("This picture is larger than 60 MB".into());
    }
    let folder = tempfile::tempdir_in(&ctx.paths.temp_dir).map_err(|_| "Tezbar could not create a temporary folder")?;
    let bytes = jpeg(path, folder.path()).await?;
    hand_over(ctx, &target("image/", &bytes)).await
}

/// The picture on the clipboard, as a file in `folder`.
async fn copied(ctx: &ExtensionContext, folder: &Path) -> Option<PathBuf> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "image"})).await.ok()?;
    let bytes = STANDARD.decode(text(&reply, "data")).ok().filter(|bytes| !bytes.is_empty())?;
    let path = folder.join("clipboard.png");
    tokio::fs::write(&path, bytes).await.ok()?;
    Some(path)
}

/// The first picture among the files selected in Finder.
async fn selected(ctx: &ExtensionContext) -> Option<PathBuf> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files"})).await.ok()?;
    let files = reply.as_array().or_else(|| reply["files"].as_array())?;
    files.iter().filter_map(|file| file.as_str().or_else(|| file["path"].as_str())).map(PathBuf::from).find(|path| path.is_absolute() && is_picture(path))
}

struct Pictures;

impl App for Pictures {
    fn home(&self, _payload: &Value) -> Value {
        json!({"opened": false})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["opened"] == true {
            return Ok(());
        }
        screen["opened"] = json!(true);
        let folder = tempfile::tempdir_in(&ctx.paths.temp_dir).map_err(|_| "Tezbar could not create a temporary folder")?;
        let (origin, found) = match copied(ctx, folder.path()).await {
            Some(path) => ("the clipboard", Some(path)),
            None => ("the selected file", selected(ctx).await),
        };
        if let Some(path) = found {
            match send_file(ctx, &path).await {
                Ok(()) => screen["note"] = json!(format!("The picture from {origin} was sent to Smart Calendars.")),
                Err(error) => screen["note"] = json!(format!("The picture from {origin} was not sent. {error}")),
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let note = text(screen, "note");
        let hint = if note.is_empty() { "There is no picture on the clipboard and none is selected in Finder. Choose one here." } else { note };
        let fields = vec![
            kit::describe("Picture", hint),
            kit::field("FilePicker", "picture", "Choose a Picture", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false})),
        ];
        let actions = vec![view.submit("Create Event or Reminder", "send", Value::Null), view.action("Get Smart Calendars", "open", STORE_PAGE)];
        Page::new("Event from a Picture", kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, _verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = &payload["formValues"]["picture"];
        let Some(path) = given.as_str().or_else(|| given[0].as_str()).filter(|path| !path.is_empty()) else {
            return Err(kit::invalid(screen, payload, &[("picture", "Choose a picture first".into())]));
        };
        if let Err(error) = send_file(ctx, Path::new(path)).await {
            return Err(kit::invalid(screen, payload, &[("picture", error)]));
        }
        *screen = json!({"opened": true, "note": "The picture was sent to Smart Calendars."});
        Ok(After::Said("Sent to Smart Calendars".into(), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "create-calendar-event-from-image" {
        return kit::serve(&Pictures, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let copied = kit::clipboard(ctx).await?;
    if copied.is_empty() {
        return Err("The clipboard has no text. Copy something with a date first.".into());
    }
    if copied.len() > TEXT_LIMIT {
        return Err("The text on the clipboard is too long. Copy only the part about the event.".into());
    }
    let address = if command == "create-calendar-event-from-url" {
        let single = !copied.chars().any(char::is_whitespace);
        let url = single.then(|| web::safe_link(&copied)).flatten();
        target("webpage/", url.ok_or("The clipboard does not hold a web address. Copy one that starts with https:// first.")?.as_bytes())
    } else {
        target("", copied.as_bytes())
    };
    hand_over(ctx, &address).await?;
    Ok(sdk::no_view("Sent to Smart Calendars"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_is_packed_for_the_app() {
        assert_eq!(target("", "Обед 🙂 13:00".as_bytes()), "smartcalendars://0J7QsdC10LQg8J%2BZgiAxMzowMA%3D%3D");
        assert_eq!(target("webpage/", b"https://a.example/"), "smartcalendars://webpage/aHR0cHM6Ly9hLmV4YW1wbGUv");
    }

    #[test]
    fn pictures_are_known_by_their_ending() {
        assert!(is_picture(Path::new("/a/Афиша.JPG")) && is_picture(Path::new("b.tiff")));
        assert!(!is_picture(Path::new("/a/notes.txt")) && !is_picture(Path::new("png")));
    }
}
