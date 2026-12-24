//! Orshot: asks the service for a picture of a tweet or a website and saves it as a PNG file.
use crate::kit::{self, text};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;
use url::Url;

const API: &str = "https://orshot.com/api/templates/make-playground-request";
const LIMIT: usize = 48 * 1024 * 1024;

/// What the two commands differ in.
struct Shot {
    template: &'static str,
    /// The name of the command argument and of the field the service expects.
    field: &'static str,
    file: &'static str,
}

const TWEET: Shot = Shot { template: "tweet-image", field: "tweetUrl", file: "tweet-screenshot" };
const WEBSITE: Shot = Shot { template: "website-screenshot", field: "websiteUrl", file: "website-screenshot" };

fn address(shot: &Shot, payload: &Value) -> Result<String, String> {
    let typed = text(&payload["argumentValues"], shot.field);
    let url = kit::typed_url(typed);
    if shot.field == WEBSITE.field {
        return url.ok_or_else(|| "Enter the address of a website, such as example.com".into());
    }
    let tweet = |raw: &String| {
        let url = Url::parse(raw).ok()?;
        let host = url.host_str()?.trim_start_matches("www.").trim_start_matches("mobile.").to_owned();
        let mut parts = url.path_segments()?.skip_while(|part| *part != "status").skip(1);
        let id = parts.next()?;
        let numeric = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
        (matches!(host.as_str(), "x.com" | "twitter.com") && numeric).then_some(())
    };
    url.filter(|raw| tweet(raw).is_some())
        .ok_or_else(|| "Enter the link of a tweet, such as x.com/name/status/123".into())
}

/// The folder from the settings. The default follows a desktop that Windows keeps in OneDrive.
fn folder(preference: &str) -> Option<PathBuf> {
    let wanted = preference.trim();
    let home = dirs::home_dir();
    match wanted.strip_prefix('~') {
        _ if wanted.is_empty() || matches!(wanted, "~/Desktop" | "~\\Desktop") => {
            dirs::desktop_dir().or_else(|| home.map(|home| home.join("Desktop")))
        }
        Some(rest) => home.map(|home| home.join(rest.trim_start_matches(['/', '\\']))),
        None => Some(PathBuf::from(wanted)),
    }
}

/// The picture inside `data:image/png;base64,...`.
fn picture(answer: &Value) -> Result<Vec<u8>, String> {
    let content = text(&answer["data"], "content");
    if content.is_empty() {
        return Err("Orshot did not return a picture. Try again.".into());
    }
    let encoded = content.split_once(',').map(|(_, data)| data.trim()).unwrap_or_default();
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap_or_default();
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Orshot returned something that is not a PNG picture".into());
    }
    Ok(bytes)
}

/// Writes a new file and never replaces one.
fn save(folder: &Path, name: &str, bytes: &[u8]) -> Result<String, String> {
    for copy in 1..=50 {
        let file = if copy == 1 { format!("{name}.png") } else { format!("{name}-{copy}.png") };
        let path = folder.join(&file);
        match std::fs::File::options().write(true).create_new(true).open(&path) {
            Ok(mut out) => {
                if out.write_all(bytes).and_then(|()| out.sync_all()).is_err() {
                    drop(out);
                    let _ = std::fs::remove_file(&path);
                    return Err("The picture could not be written. Check the free space on the disk.".into());
                }
                return Ok(file);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err("Tezbar cannot write to the save folder. Choose another one in the extension settings.".into()),
        }
    }
    Err("The save folder already has too many pictures with this name".into())
}

async fn take(shot: &Shot, payload: &Value) -> Result<String, String> {
    let address = address(shot, payload)?;
    let preferences = &payload["preferences"];
    let folder = folder(text(preferences, "saveDirectory"))
        .filter(|folder| folder.is_absolute() && folder.is_dir())
        .ok_or("The save folder does not exist. Choose another one in the extension settings.")?;
    let key = text(preferences, "apiKey").trim();
    let mut body = json!({
        "templateSlug": shot.template, "modifications": {shot.field: address},
        "responseType": "base64", "responseFormat": "png", "renderType": "images", "source": "raycast-extension",
    });
    if !key.is_empty() {
        body["userAPIKey"] = json!(key);
    }
    let answer = kit::read(web::Request::post(API, body).timeout(100).limit(LIMIT), key).await?;
    let bytes = picture(&answer)?;
    let name = format!("{}-{}", shot.file, chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ"));
    tokio::task::spawn_blocking(move || save(&folder, &name, &bytes))
        .await
        .map_err(|_| "The picture could not be saved")?
}

pub async fn handle(_ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let shot = match command {
        "create-tweet-screenshot" => TWEET,
        "create-website-screenshot" => WEBSITE,
        _ => return Err("Unknown command".into()),
    };
    let file = take(&shot, payload).await?;
    Ok(sdk::no_view(&format!("Saved as {file}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked_before_they_are_sent() {
        let with = |shot: &Shot, raw: &str| address(shot, &json!({"argumentValues": {shot.field: raw}}));
        for good in ["x.com/a/status/12", "https://twitter.com/a/status/12?s=20", "https://www.x.com/i/web/status/12/photo/1", "mobile.twitter.com/a/status/1"] {
            assert!(with(&TWEET, good).is_ok(), "{good}");
        }
        for bad in ["", "x.com/a", "x.com/a/status/", "x.com/a/status/12a", "example.com/a/status/12", "🙂"] {
            assert!(with(&TWEET, bad).is_err(), "{bad}");
        }
        assert_eq!(with(&WEBSITE, " orshot.com ").as_deref(), Ok("https://orshot.com/"));
        assert!(with(&WEBSITE, "file:///etc/passwd").is_err() && with(&WEBSITE, "").is_err());
    }

    #[test]
    fn only_png_pictures_are_accepted() {
        let wrap = |bytes: &[u8]| {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            json!({"data": {"content": format!("data:image/png;base64,{data}")}})
        };
        assert_eq!(picture(&wrap(b"\x89PNG\r\n\x1a\nrest")).unwrap(), b"\x89PNG\r\n\x1a\nrest");
        for bad in [wrap(b"GIF89a"), json!({}), json!({"data": {"content": "no comma"}}), json!({"data": {"content": "a,%%%"}})] {
            assert!(picture(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_is_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(save(folder.path(), "a", b"1").as_deref(), Ok("a.png"));
        assert_eq!(save(folder.path(), "a", b"2").as_deref(), Ok("a-2.png"));
        assert_eq!(std::fs::read(folder.path().join("a.png")).unwrap(), b"1");
        assert!(save(&folder.path().join("missing"), "a", b"1").is_err());
    }

    #[test]
    fn the_home_folder_is_expanded() {
        assert_eq!(folder("~/Pictures/снимки"), dirs::home_dir().map(|home| home.join("Pictures/снимки")));
        assert_eq!(folder(""), folder("~/Desktop"));
    }
}
