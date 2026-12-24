//! Google Lens: gives a picture a public address through the extension author's server, then
//! opens Google Lens for that address.
use crate::files::{confirm, safe_name, size};
#[cfg(not(target_os = "macos"))]
use base64::Engine;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVER: &str = "https://google-lens.yencheng.dev";
const MAX_IMAGE: u64 = 20 * 1024 * 1024;

fn mime(name: &str) -> Option<&'static str> {
    Some(match Path::new(name).extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

struct Picture {
    name: String,
    mime: &'static str,
    bytes: Vec<u8>,
}

/// The first selected file, if it is a picture. Other files do not stop a screenshot.
async fn selected(ctx: &ExtensionContext) -> Option<PathBuf> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files"})).await.ok()?;
    let path = PathBuf::from(reply.as_array()?.first()?.as_str()?);
    mime(&path.to_string_lossy()).map(|_| path)
}

async fn read(path: &Path) -> Result<Picture, String> {
    let name = safe_name(&path.to_string_lossy(), "image");
    let mime = mime(&name).ok_or("Google Lens accepts PNG, JPEG, GIF and WebP pictures")?;
    let info = tokio::fs::metadata(path).await.map_err(|_| "The selected picture could not be read")?;
    if info.len() > MAX_IMAGE {
        return Err(format!("The picture is too large ({}). The limit is {}.", size(info.len()), size(MAX_IMAGE)));
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| "The selected picture could not be read")?;
    Ok(Picture { name, mime, bytes })
}

/// Lets the user mark a part of the screen. `None` means they changed their mind.
#[cfg(not(target_os = "macos"))]
async fn screenshot(ctx: &ExtensionContext) -> Result<Option<Picture>, String> {
    use sdk::{CaptureReply, CaptureTarget, CAPTURE_FEATURE};
    if !ctx.supports(CAPTURE_FEATURE) {
        return Err("This version of Tezbar cannot capture a part of the screen. Select a picture in File Explorer first, or update Tezbar.".into());
    }
    let CaptureReply::Captured { images } = ctx.capture_screen(CaptureTarget::InteractiveRegion, 4096).await? else {
        return Ok(None);
    };
    let Some(image) = images.into_iter().next() else {
        return Ok(None);
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(image.data).map_err(|_| "The screenshot could not be read")?;
    Ok(Some(Picture { name: "screenshot.png".into(), mime: "image/png", bytes }))
}

#[cfg(target_os = "macos")]
async fn screenshot(_ctx: &ExtensionContext) -> Result<Option<Picture>, String> {
    let folder = tempfile::tempdir().map_err(|_| "The screenshot could not be saved")?;
    let path = folder.path().join("screenshot.png");
    let run = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/sbin/screencapture"))
        .arg("-i")
        .arg(&path)
        .kill_on_drop(true)
        .status();
    tokio::time::timeout(std::time::Duration::from_secs(120), run)
        .await
        .map_err(|_| "The screenshot took too long")?
        .map_err(|_| "The screenshot tool could not be started")?;
    match tokio::fs::read(&path).await {
        Ok(bytes) => Ok(Some(Picture { name: "screenshot.png".into(), mime: "image/png", bytes })),
        Err(_) => Ok(None),
    }
}

fn lens_link(reply: &Value) -> Option<String> {
    let name = ui::text(reply, "filename");
    let fine = !name.is_empty() && name.len() <= 200 && !name.contains(['/', '\\', '?', '#']) && !name.starts_with('.');
    fine.then(|| {
        let image = format!("{SERVER}/image/{}", sdk::encode_component(name));
        format!("https://lens.google.com/uploadbyurl?url={}", sdk::encode_component(&image))
    })
}

async fn upload(picture: Picture) -> Result<String, String> {
    let part = reqwest::multipart::Part::bytes(picture.bytes)
        .file_name(picture.name)
        .mime_str(picture.mime)
        .map_err(|_| "The picture type is not supported")?;
    let form = reqwest::multipart::Form::new().part("image", part);
    let reply = web::Request::new(reqwest::Method::POST, format!("{SERVER}/upload-image"))
        .body(web::Body::Multipart(form))
        .timeout(90)
        .send()
        .await
        .map_err(|reason| format!("The picture was not uploaded. {reason}"))?;
    match reply.status {
        // There are no credentials here, so the usual advice about them would mislead.
        401 | 403 => return Err("The upload server refused the picture. Try again later.".into()),
        413 => return Err("The upload server says the picture is too large".into()),
        _ => {}
    }
    let reply = reply.success().map_err(|reason| format!("The picture was not uploaded. {reason}"))?.json()?;
    lens_link(&reply).ok_or_else(|| "The upload server did not return a picture address. Try again later.".into())
}

async fn search(ctx: &ExtensionContext, quiet: bool) -> CoreResult {
    let warning = "It leaves your computer: a server run by the author of the Google Lens extension makes it public, and \
                   Google Lens reads it from there. It cannot be taken back from here, so do not send anything private.";
    let picture = match selected(ctx).await {
        // A selection can be old or in another window, so the file is always named first.
        Some(path) => {
            let name = safe_name(&path.to_string_lossy(), "image");
            let detail = format!("{warning}\n\nTo search with a screenshot instead, cancel and clear the file selection.");
            if !confirm(ctx, &format!("Upload {name} for Google Lens?"), &detail, "Upload").await? {
                return Ok(sdk::no_view("Nothing was uploaded"));
            }
            read(&path).await?
        }
        None => {
            if !quiet && !confirm(ctx, "Upload a screenshot for Google Lens?", warning, "Take Screenshot").await? {
                return Ok(sdk::no_view("Nothing was uploaded"));
            }
            match screenshot(ctx).await? {
                Some(picture) => picture,
                None => return Ok(sdk::no_view("Screenshot cancelled")),
            }
        }
    };
    let link = upload(picture).await?;
    ui::open_url(ctx, &link).await?;
    Ok(sdk::no_view("Opening Google Lens"))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => search(ctx, payload["preferences"]["turnOffUploadAlert"] == true).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_file_name_becomes_a_link() {
        assert_eq!(
            lens_link(&json!({"filename": "a b.png"})).unwrap(),
            "https://lens.google.com/uploadbyurl?url=https%3A%2F%2Fgoogle-lens.yencheng.dev%2Fimage%2Fa%2520b.png"
        );
        for bad in [json!({}), json!({"filename": ""}), json!({"filename": "../x"}), json!({"filename": 4}), json!({"error": "no"})] {
            assert!(lens_link(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn picture_types_ignore_case() {
        assert_eq!(mime("C:\\кот.JPG"), Some("image/jpeg"));
        assert!(mime("notes.txt").is_none() && mime("png").is_none());
    }
}
