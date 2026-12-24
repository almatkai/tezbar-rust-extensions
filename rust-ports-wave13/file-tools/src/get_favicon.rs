//! Get Favicon: copies, links to or downloads the icon of a website.
//!
//! The icon comes from Google's public favicon service, which is given the host name only.
use crate::shared;
use serde_json::{json, Value};
use std::{io::Write, net::IpAddr};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

const SERVICE: &str = "https://www.google.com/s2/favicons";

/// The host of whatever the user typed. Local names are refused: they would be sent to a
/// public service that cannot know them.
fn website(raw: &str) -> Result<String, String> {
    const INVALID: &str = "Enter a website address, for example raycast.com";
    let raw = raw.trim();
    let address = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = Url::parse(&address).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err(INVALID.into());
    }
    let private = match url.host().ok_or(INVALID)? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            if !name.contains('.') && name != "localhost" {
                return Err(INVALID.into());
            }
            ["localhost", "local", "internal", "lan", "home"].contains(&name.rsplit('.').next().unwrap_or_default())
        }
        Host::Ipv4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Host::Ipv6(ip) => IpAddr::V6(ip).is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
    };
    if private {
        return Err("Icons can only be looked up for public websites".into());
    }
    Ok(url.host_str().unwrap_or_default().to_owned())
}

fn icon_url(host: &str, preferences: &Value) -> String {
    let size = match ui::text(preferences, "defaultIconSize") {
        "64" => "64",
        _ => "32",
    };
    let mut url = String::from(SERVICE);
    url.push_str(&format!("?sz={size}&domain={}", sdk::encode_form_query(host)));
    url
}

/// Downloads the icon and re-encodes it, so that a saved `.png` really is a PNG.
async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let reply = web::Request::get(url).follow().limit(2 * 1024 * 1024).send().await?;
    if reply.status == 404 {
        return Err("No favicon was found for that website".into());
    }
    let body = reply.success()?.body;
    shared::blocking(move || {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(body))
            .with_guessed_format()
            .map_err(|_| "The favicon could not be read")?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(2048);
        limits.max_image_height = Some(2048);
        reader.limits(limits);
        let picture = reader.decode().map_err(|_| "The service did not return an image")?;
        let mut png = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).map_err(|_| "The favicon could not be converted")?;
        Ok(png.into_inner())
    })
    .await
}

async fn copy(ctx: &ExtensionContext, png: Vec<u8>) -> CoreResult {
    let dir = ctx.paths.data_dir.clone();
    // One file, replaced on every copy, so nothing piles up.
    let path = shared::blocking(move || {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
        temp.write_all(&png).map_err(|e| e.to_string())?;
        let path = dir.join("copied-favicon.png");
        temp.persist(&path).map_err(|e| e.error.to_string())?;
        Ok(path)
    })
    .await?;
    let reply = ctx.host("host.clipboard.writeImage", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view("Favicon copied"))
}

async fn download(ctx: &ExtensionContext, host: &str, folder: &str, png: Vec<u8>) -> CoreResult {
    let folder = shared::expand_home(if folder.trim().is_empty() { "~/Downloads" } else { folder });
    if !folder.is_absolute() {
        return Err("Set a full folder path as the download directory".into());
    }
    let name = shared::safe_file_name(&format!("{host}-favicon.png"));
    let path = shared::blocking(move || {
        std::fs::create_dir_all(&folder).map_err(|e| format!("The download folder cannot be used: {e}"))?;
        let mut temp = tempfile::NamedTempFile::new_in(&folder)
            .map_err(|e| format!("The download folder cannot be written to: {e}"))?;
        temp.write_all(&png).map_err(|e| format!("The favicon could not be saved: {e}"))?;
        shared::place(temp.into_temp_path(), &folder, &name)
    })
    .await?;
    // The download has already succeeded, so a failed reveal is not reported as an error.
    let _ = shared::reveal(ctx, &path.to_string_lossy()).await;
    Ok(sdk::no_view(&format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy())))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    let host = website(ui::text(&payload["argumentValues"], "url"))?;
    let url = icon_url(&host, preferences);
    match command {
        "copy-url" => {
            ui::checked(sdk::copy(ctx, &url).await?, "Tezbar could not write to the clipboard")?;
            Ok(sdk::no_view("Favicon URL copied"))
        }
        "copy" => copy(ctx, fetch(&url).await?).await,
        _ => download(ctx, &host, ui::text(preferences, "downloadDirectory"), fetch(&url).await?).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_reduced_to_a_public_host() {
        for (raw, host) in [
            ("raycast.com", "raycast.com"),
            (" https://www.example.org/a?b=c ", "www.example.org"),
            ("http://example.org:8080", "example.org"),
            ("https://user:secret@example.org/", "example.org"),
            ("почта.рф", "xn--80a1acny.xn--p1ai"),
        ] {
            assert_eq!(website(raw).as_deref(), Ok(host), "{raw}");
        }
        for raw in ["", "word", "ftp://example.org", "javascript:alert(1)", "🙂", "a b.com"] {
            assert!(website(raw).unwrap_err().contains("website address"), "{raw}");
        }
        for raw in ["localhost:3000", "http://192.168.1.1/admin", "printer.local", "10.0.0.1", "[::1]"] {
            assert!(website(raw).unwrap_err().contains("public"), "{raw}");
        }
        assert!(website(&"x".repeat(100_000)).is_err());
    }

    #[test]
    fn the_size_preference_is_used() {
        assert_eq!(icon_url("a.com", &json!({"defaultIconSize": "64"})), format!("{SERVICE}?sz=64&domain=a.com"));
        assert_eq!(icon_url("a.com", &json!({"defaultIconSize": "9&x"})), format!("{SERVICE}?sz=32&domain=a.com"));
    }
}
