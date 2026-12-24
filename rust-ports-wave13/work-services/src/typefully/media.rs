//! Images of a post: taking one from the clipboard, checking files, and sending them.
use super::{set_path, Api};
use crate::shared;
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

pub const MOST: usize = 4;
const KINDS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];
/// More than any of the platforms accepts.
const BIGGEST: u64 = 100 * 1024 * 1024;
const TRIES: usize = 45;

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("draft-images")
}

fn kind(path: &Path) -> Option<String> {
    let kind = path.extension()?.to_str()?.to_lowercase();
    KINDS.contains(&kind.as_str()).then_some(kind)
}

/// Finds bad files before anything is asked or sent.
pub async fn check(images: &[String]) -> Result<(), String> {
    for image in images {
        let path = Path::new(image);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = shared::shorten(&name, 60);
        if kind(path).is_none() {
            return Err(format!("{name} is not a PNG, JPEG, WebP or GIF image"));
        }
        let size = tokio::fs::metadata(path).await.ok().filter(|m| m.is_file()).map(|m| m.len());
        match size {
            None | Some(0) => return Err(format!("{name} is empty or no longer there. Attach it again.")),
            Some(size) if size > BIGGEST => return Err(format!("{name} is too large")),
            _ => {}
        }
    }
    Ok(())
}

/// A file name Typefully accepts, with the ending in lower case.
fn safe_name(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut name = String::new();
    for c in stem.chars() {
        let c = if c.is_ascii_alphanumeric() || "_.()-".contains(c) { c } else { '_' };
        if !(c == '_' && name.ends_with('_')) && name.len() < 200 {
            name.push(c);
        }
    }
    if name.is_empty() {
        name.push_str("image");
    }
    format!("{name}.{}", kind(path).unwrap_or_else(|| "png".into()))
}

/// Uploads one image and waits until Typefully has processed it.
pub async fn upload(api: &Api, set: &str, image: &str) -> Result<String, String> {
    let path = Path::new(image);
    let bytes = tokio::fs::read(path).await.map_err(|_| "The file could not be read.")?;
    let base = format!("{}/media", set_path(set));
    let body = json!({"file_name": safe_name(path)});
    let place = api.send(Method::POST, &format!("{base}/upload"), Some(body)).await?;
    let id = shared::plain(&place["media_id"]);
    if id.is_empty() {
        return Err("Typefully sent an unexpected answer.".into());
    }
    // The address is signed: it takes no key, and it must not be told a content type.
    web::Request::new(Method::PUT, ui::text(&place, "upload_url"))
        .body(web::Body::Bytes(bytes, String::new()))
        .timeout(120)
        .send()
        .await?
        .success()
        .map_err(|_| "The image storage refused the file.")?;
    for attempt in 0..TRIES {
        let media = api.get(&format!("{base}/{}", shared::segment(&id))).await?;
        match ui::text(&media, "status") {
            "ready" => return Ok(id),
            "error" | "failed" => return Err("Typefully could not process it.".into()),
            _ => tokio::time::sleep(Duration::from_millis(if attempt < 5 { 400 } else { 2000 })).await,
        }
    }
    Err("Typefully is still processing it. Try again in a minute.".into())
}

pub async fn from_clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let nothing = "Copy an image first. For an image file, use the Images field.";
    let reply = ctx.host("host.clipboard.read", json!({"format": "image"})).await.map_err(|_| nothing)?;
    let bytes = STANDARD.decode(ui::text(&reply, "data")).map_err(|_| nothing)?;
    if bytes.is_empty() {
        return Err(nothing.into());
    }
    let folder = folder(ctx);
    let file = folder.join(format!("clipboard-{}.png", chrono::Utc::now().timestamp_micros()));
    let saved = async {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(&file, bytes).await
    };
    saved.await.map_err(|_| "The image could not be saved")?;
    Ok(file.to_string_lossy().into_owned())
}

/// Removes copies of clipboard images. Files the user chose are never touched.
pub async fn discard(ctx: &ExtensionContext, images: &[String]) {
    let folder = folder(ctx);
    for image in images.iter().map(Path::new).filter(|path| path.parent() == Some(&folder)) {
        let _ = tokio::fs::remove_file(image).await;
    }
}

/// Copies left behind by a form that was closed go after a day.
pub async fn tidy(ctx: &ExtensionContext) {
    let Ok(mut entries) = tokio::fs::read_dir(folder(ctx)).await else { return };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let age = entry.metadata().await.ok().and_then(|m| m.modified().ok()).and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > Duration::from_secs(24 * 3600)) {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_plain() {
        for (path, name) in [
            ("a/Screen Shot (1).PNG", "Screen_Shot_(1).png"),
            ("Фото 🎉.jpeg", "_.jpeg"),
            (".gif", ".gif.png"),
            ("", "image.png"),
        ] {
            assert_eq!(safe_name(Path::new(path)), name, "{path}");
        }
        assert!(safe_name(Path::new(&format!("{}.webp", "a".repeat(5000)))).len() < 210);
    }
}
