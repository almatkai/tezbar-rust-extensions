//! Pika: opens a website, a picture address or a picture file in the pika.style editor.
use crate::shared::{self, blocking, confirm, Step};
use base64::Engine;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://pika.style/";
const UPLOAD: &str = "https://pika.style/api/addPublicImage";
/// The service takes at most 4 MB; like the original this stays a little below.
const LARGEST: u64 = 39 * 1024 * 1024 / 10;

/// The address as it was meant: without a scheme it is a secure one.
fn target(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let full = if lower.starts_with("http://") || lower.starts_with("https://") { raw.to_owned() } else { format!("https://{raw}") };
    let link = web::safe_link(&full)?;
    let url = Url::parse(&link).ok()?;
    // A name without a dot, such as "localhost", is nothing the service could open.
    let host = url.host_str()?;
    (host.trim_matches('.').contains('.') && !raw.contains(char::is_whitespace)).then_some(link)
}

fn editor(source: &str, link: &str) -> Result<String, String> {
    let mut url = Url::parse(SITE).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("utm_source", source).append_pair("use", link);
    Ok(url.into())
}

fn picture(path: &Path) -> Result<Vec<u8>, String> {
    let info = std::fs::metadata(path).map_err(|_| "That file does not exist")?;
    if !info.is_file() {
        return Err("Choose a file, not a folder".into());
    }
    if info.len() > LARGEST {
        return Err("The file cannot be larger than 3.9 MB".into());
    }
    let bytes = std::fs::read(path).map_err(|error| format!("Could not read the file: {error}"))?;
    if !is_picture(&bytes) {
        return Err("That file is not a picture".into());
    }
    Ok(bytes)
}

/// Nothing else than a picture leaves the computer by mistake.
fn is_picture(bytes: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_lowercase();
    match bytes {
        [0x89, b'P', b'N', b'G', ..] | [0xff, 0xd8, 0xff, ..] | [b'G', b'I', b'F', b'8', ..] | [b'B', b'M', ..] => true,
        [b'I', b'I', 0x2a, 0, ..] | [b'M', b'M', 0, 0x2a, ..] => true,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => true,
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] => [&b"avif"[..], b"avis", b"heic", b"heix", b"mif1"].iter().any(|known| brand.starts_with(known)),
        _ => start.contains("<svg"),
    }
}

async fn upload(path: PathBuf) -> Result<String, String> {
    let bytes = blocking(move || picture(&path)).await?;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let request = web::Request::post(UPLOAD, json!({"baseData": data, "source": "raycast"})).timeout(60);
    let reply = request.send().await?;
    let answer = reply.json().unwrap_or_default();
    if let Some(link) = answer["url"].as_str().and_then(web::safe_link) {
        return Ok(link);
    }
    match shared::show(&answer["error"]) {
        said if !said.is_empty() => Err(format!("Pika did not take the picture: {said}")),
        _ => {
            reply.success()?;
            Err("Pika did not return an address for the picture. Try again.".into())
        }
    }
}

fn text_field(id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node("Form.TextField", json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

fn form(state: &mut Value, command: &str, url: &str) -> Value {
    let mut view = ui::View::default();
    let (title, fields, submit) = if command == "openImage" {
        let picker = ui::node("Form.FilePicker", json!({"id": "file", "title": "Picture", "allowMultipleSelection": false}), vec![]);
        let note = "At most 3.9 MB. The picture is uploaded to pika.style and stored there temporarily.";
        let note = ui::node("Form.Description", json!({"title": "Note", "text": note}), vec![]);
        ("Open Image in Pika", vec![picker, note], "Open in Pika")
    } else {
        ("Open URL in Pika", vec![text_field("url", "Website or picture address", url, "website.com or website.com/landing.png")], "Open in pika.style")
    };
    let action = view.submit(submit, "submit", Value::Null);
    shared::finish(state, view, title, ui::node("Form", json!({"actionIds": [action]}), fields))
}

async fn open(ctx: &ExtensionContext, source: &str, link: &str) -> CoreResult {
    ui::open_url(ctx, &editor(source, link)?).await?;
    Ok(ui::hud("Opening in pika.style"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => Ok(reply),
        Step::Show { .. } => {
            let saved = sdk::read_store(ctx, "settings").await.unwrap_or_default();
            Ok(form(state, command, ui::text(&saved, "url")))
        }
        Step::Verb(_, _) if command == "openImage" => {
            let value = &payload["formValues"]["file"];
            let path = value.as_str().or_else(|| value[0].as_str()).unwrap_or_default().trim();
            if path.is_empty() {
                return Err("Choose a picture first".into());
            }
            let path = PathBuf::from(path);
            let check = path.clone();
            blocking(move || picture(&check)).await?;
            let name = shared::line(&path.file_name().unwrap_or_default().to_string_lossy());
            let message = format!("\"{name}\" goes to pika.style and is stored there temporarily.");
            if !confirm(ctx, "Upload this picture?", &message, "Upload").await? {
                return Ok(sdk::unchanged());
            }
            let link = upload(path).await?;
            open(ctx, "Pika for Raycast(Image)", &link).await
        }
        Step::Verb(_, _) => {
            let typed = ui::bounded(ui::text(&payload["formValues"], "url"), 4000);
            let link = target(&typed).ok_or("That is not a web address")?;
            shared::remember(ctx, "settings", "url", json!(typed.trim())).await?;
            open(ctx, "Pika for Raycast(URL)", &link).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_completed_and_checked() {
        assert_eq!(target(" example.com/a?b=c&d=1 ").as_deref(), Some("https://example.com/a?b=c&d=1"));
        assert_eq!(target("HTTP://example.com").as_deref(), Some("http://example.com/"));
        assert_eq!(target("пример.рф").as_deref(), Some("https://xn--e1afmkfd.xn--p1ai/"));
        for bad in ["", "localhost", "a b.com", "javascript:alert(1)", "file:///c:/x.png", "https://u:p@a.com", "https://"] {
            assert_eq!(target(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_address_is_one_value_of_the_editor() {
        let link = editor("Pika for Raycast(URL)", "https://a.com/?x=1&use=2").unwrap();
        let url = Url::parse(&link).unwrap();
        assert_eq!(url.query_pairs().filter(|(key, _)| key == "use").map(|(_, value)| value.into_owned()).collect::<Vec<_>>(), ["https://a.com/?x=1&use=2"]);
    }

    #[test]
    fn only_small_pictures_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            picture(&path).map(|bytes| bytes.len())
        };
        assert_eq!(at("фото.png", b"\x89PNG\r\n"), Ok(6));
        assert_eq!(at("a.svg", b"<?xml version='1.0'?><svg/>"), Ok(27));
        assert!(at("secret.png", b"password").is_err() && at("empty.png", b"").is_err());
        assert!(at("big.png", &[&b"\x89PNG"[..], &vec![0; 4_100_000]].concat()).is_err());
        assert!(picture(dir.path()).is_err() && picture(&dir.path().join("none")).is_err());
    }
}
