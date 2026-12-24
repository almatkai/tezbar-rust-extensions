//! UploadKit: sends one image to storage and copies its public address.
use crate::kit::{self, detail, text, After, Api, App, Fault, Page, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DASHBOARD: &str = "https://app.uploadkit.dev";
/// The image is held in memory while it is sent.
const LARGEST: u64 = 200 * 1024 * 1024;

struct UploadKit {
    preferences: Value,
}

fn mime(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "jpeg" | "jpg" => "image/jpeg",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        _ => return None,
    })
}

fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut amount = bytes as f64 / 1024.0;
    let mut unit = "KB";
    for next in ["MB", "GB"] {
        if amount >= 1024.0 {
            (amount, unit) = (amount / 1024.0, next);
        }
    }
    format!("{amount:.1} {unit}")
}

struct Image {
    name: String,
    mime: &'static str,
    bytes: Vec<u8>,
}

fn read_image(path: &Path) -> Result<Image, String> {
    let file = std::fs::metadata(path).map_err(|_| "This file cannot be read")?;
    if !file.is_file() {
        return Err("Choose an image, not a folder".into());
    }
    let mime = mime(path).ok_or("Choose an AVIF, BMP, GIF, HEIC, JPEG, PNG, SVG, TIFF or WebP image")?;
    if file.len() == 0 {
        return Err("This file is empty".into());
    }
    if file.len() > LARGEST {
        return Err("Images over 200 MB cannot be sent from here".into());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Image { name, mime, bytes: std::fs::read(path).map_err(|_| "This file cannot be read")? })
}

impl UploadKit {
    fn api(&self) -> Result<Api, Fault> {
        let key = kit::setting(&self.preferences, "apiKey", "UploadKit API key", Some(("Open UploadKit", DASHBOARD)))?;
        Ok(Api { base: "https://api.uploadkit.dev/api/v1".into(), authorization: format!("Bearer {key}"), own: false })
    }

    /// Asks for a place, sends the file there, and says that it arrived.
    async fn send(&self, image: Image) -> Result<Value, Fault> {
        let api = self.api()?;
        let request = json!({
            "fileName": image.name, "fileSize": image.bytes.len(), "contentType": image.mime,
            "routeSlug": "default", "metadata": {"source": "tezbar"},
        });
        let place = api.json(&api.write(Method::POST, "/upload/request", web::Body::Json(request)).await?)?;
        let (id, target) = (text(&place, "fileId"), text(&place, "uploadUrl"));
        if id.is_empty() || target.is_empty() {
            return Err("UploadKit did not say where to send the image".into());
        }
        // The address carries its own permission; the API key stays with UploadKit.
        let body = web::Body::Bytes(image.bytes, image.mime.into());
        let sent = web::Request::new(Method::PUT, target).timeout(240).body(body).send().await?;
        if !sent.ok() {
            return Err(format!("The storage refused the image (HTTP {}). Try again.", sent.status).into());
        }
        let done = api.write(Method::POST, "/upload/complete", web::Body::Json(json!({"fileId": id}))).await?;
        let file = api.json(&done)?["file"].clone();
        if text(&file, "status") != "UPLOADED" || web::safe_link(text(&file, "url")).is_none() {
            return Err("UploadKit did not confirm the upload".into());
        }
        Ok(file)
    }
}

impl App for UploadKit {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "form"})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        self.api().map(|_| ())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "form" {
            let picker = json!({"allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true, "required": true});
            let about = "The image goes to the storage of your UploadKit project, and anyone who has its address can see it. The address is copied when the upload is done.";
            let fields = vec![kit::field("FilePicker", "image", "Image", screen, json!([]), picker), kit::describe("", about)];
            let actions = vec![
                view.submit("Upload Image", "upload", Value::Null),
                view.action("Open UploadKit", "open", DASHBOARD),
                view.action("Open Settings", "settings", Value::Null),
            ];
            return Page::new("Upload Image", kit::form(fields, actions));
        }
        let file = &screen["file"];
        let (url, name) = (text(file, "url"), kit::show(&file["name"]));
        // Brackets would end the image address early.
        let picture = web::safe_link(url).unwrap_or_default().replace('(', "%28").replace(')', "%29");
        let said = if screen["copied"] == true { "The address was copied." } else { "The address could not be copied. Use Copy Address." };
        let markdown = format!("# Upload Complete\n\n{said}\n\n![{}]({picture})", ui::escape_markdown(&name));
        let actions = vec![
            kit::copy(view, "Copy Address", url, "Address copied"),
            view.action("Open Image", "open", url),
            view.action("Upload Another Image", "back", Value::Null),
        ];
        kit::key(view, "n");
        let rows = [
            ("Name", name),
            ("Size", file["size"].as_u64().map(size).unwrap_or_default()),
            ("Type", kit::show(&file["type"])),
            ("Address", url.to_owned()),
        ];
        Page::new("Upload Complete", detail(&markdown, &rows, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "upload" {
            return Ok(After::Redraw);
        }
        let chosen = &payload["formValues"]["image"];
        let path = PathBuf::from(chosen.as_str().or(chosen[0].as_str()).unwrap_or_default());
        if path.as_os_str().is_empty() {
            return Err(kit::invalid(screen, payload, &[("image", "Choose an image".into())]));
        }
        let read = tokio::task::spawn_blocking(move || read_image(&path)).await;
        let image = match read.unwrap_or_else(|_| Err("Reading the file was interrupted".into())) {
            Ok(image) => image,
            Err(why) => return Err(kit::invalid(screen, payload, &[("image", why)])),
        };
        kit::typed(screen, payload);
        let file = self.send(image).await?;
        let copied = ui::copy_text(ctx, text(&file, "url"), "").await.is_ok();
        Ok(After::Push(json!({"name": "done", "file": file, "copied": copied})))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = UploadKit { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_sizes_are_known() {
        assert_eq!(mime(Path::new("Фото.JPEG")), Some("image/jpeg"));
        assert_eq!(mime(Path::new("a.svg")), Some("image/svg+xml"));
        assert_eq!((mime(Path::new("a.pdf")), mime(Path::new("png")), mime(Path::new(""))), (None, None, None));
        assert_eq!([size(0), size(1023), size(1536), size(5 << 30)], ["0 B", "1023 B", "1.5 KB", "5.0 GB"]);
    }

    #[test]
    fn unusable_files_are_refused_before_anything_is_sent() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("empty.png"), b"").unwrap();
        std::fs::write(folder.path().join("a.txt"), b"x").unwrap();
        std::fs::create_dir(folder.path().join("dir.png")).unwrap();
        for (name, expected) in [("empty.png", "empty"), ("a.txt", "Choose an"), ("dir.png", "folder"), ("none.png", "cannot be read")] {
            let why = read_image(&folder.path().join(name)).err().unwrap();
            assert!(why.contains(expected), "{name}: {why}");
        }
    }
}
