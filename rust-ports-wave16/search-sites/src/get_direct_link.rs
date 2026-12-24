//! Get Direct Link: replaces a copied Dropbox, Google Drive or Imgur share link with one that
//! leads to the file itself.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const NOTHING: &str = "Copy a share link from Dropbox, Google Drive or Imgur first";

#[derive(Debug, PartialEq)]
enum Found {
    Direct(&'static str, String),
    Already,
}

fn parameter(url: &Url, name: &str) -> Option<String> {
    url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).filter(|v| !v.is_empty())
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn google(url: &Url, path: &[&str]) -> Result<Found, String> {
    let id = match path {
        ["uc"] if parameter(url, "export").as_deref() == Some("download") => return Ok(Found::Already),
        ["open" | "uc"] => parameter(url, "id"),
        ["file", "d", id, ..] => Some((*id).to_owned()),
        // An account number, as in /file/u/0/d/<id>.
        ["file", "u", _, "d", id, ..] => Some((*id).to_owned()),
        ["drive", ..] => return Err("Google Drive folders have no direct link. Copy the link of a file.".into()),
        _ => None,
    };
    let id = id.filter(|id| is_id(id)).ok_or("This is not a share link of a Google Drive file")?;
    let mut link = format!("https://drive.google.com/uc?id={id}&export=download");
    // Older files need this second key.
    if let Some(key) = parameter(url, "resourcekey").filter(|key| is_id(key)) {
        link.push_str(&format!("&resourcekey={key}"));
    }
    Ok(Found::Direct("Google Drive", link))
}

fn dropbox(mut url: Url, path: &[&str]) -> Result<Found, String> {
    match path {
        ["s", _, _] | ["scl", "fi", _, _] => {}
        ["sh" | "scl", ..] => return Err("Dropbox folders have no direct link. Copy the link of a file.".into()),
        _ => return Err("This is not a share link of a Dropbox file".into()),
    }
    // `rlkey` and the like prove access, so everything except the choice of page stays.
    let kept: Vec<(String, String)> =
        url.query_pairs().filter(|(key, _)| key != "dl" && key != "raw").map(|(k, v)| (k.into(), v.into())).collect();
    url.query_pairs_mut().clear().extend_pairs(kept).append_pair("dl", "1");
    url.set_scheme("https").and_then(|()| url.set_host(Some("dl.dropboxusercontent.com")).map_err(|_| ())).map_err(|()| NOTHING)?;
    Ok(Found::Direct("Dropbox", url.into()))
}

fn imgur(path: &[&str]) -> Result<Found, String> {
    match path {
        ["a" | "gallery" | "t" | "user" | "r", ..] => {
            Err("Imgur albums hold several images. Copy the link of one image.".into())
        }
        [page] => {
            // New links put the title in front: /my-cat-AbCd123.
            let id = page.rsplit('-').next().unwrap_or_default();
            let fits = matches!(id.len(), 5..=8) && id.bytes().all(|b| b.is_ascii_alphanumeric());
            fits.then(|| Found::Direct("Imgur", format!("https://i.imgur.com/{id}.jpeg")))
                .ok_or_else(|| "This is not a share link of an Imgur image".into())
        }
        _ => Err("This is not a share link of an Imgur image".into()),
    }
}

fn direct(copied: &str) -> Result<Found, String> {
    // A link copied from a mail can be broken over two lines.
    let text: String = copied.chars().filter(|c| !c.is_whitespace()).take(4097).collect();
    let url = web::safe_link(&text).and_then(|link| Url::parse(&link).ok()).ok_or(NOTHING)?;
    let host = url.host_str().unwrap_or_default().to_owned();
    let whole = url.path().to_owned();
    let path: Vec<_> = whole.split('/').filter(|part| !part.is_empty()).collect();
    match host.as_str() {
        "drive.google.com" => google(&url, &path),
        "drive.usercontent.google.com" | "dl.dropboxusercontent.com" | "www.dl.dropboxusercontent.com" => Ok(Found::Already),
        "i.imgur.com" if !path.is_empty() => Ok(Found::Already),
        "dropbox.com" | "www.dropbox.com" => dropbox(url, &path),
        "imgur.com" | "www.imgur.com" | "m.imgur.com" => imgur(&path),
        _ => Err(NOTHING.into()),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await;
    let copied = copied.map_err(|_| "Tezbar could not read the clipboard")?;
    match direct(copied.as_str().unwrap_or_default())? {
        Found::Already => Ok(sdk::no_view("This is a direct link already")),
        Found::Direct(service, link) => {
            ui::checked(sdk::copy(ctx, &link).await?, "Tezbar could not write to the clipboard")?;
            Ok(sdk::no_view(&format!("{service} direct link copied")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(copied: &str) -> String {
        match direct(copied) {
            Ok(Found::Direct(_, link)) => link,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn share_links_become_direct() {
        for (copied, expected) in [
            ("https://drive.google.com/file/d/1a-B_c/view?usp=sharing", "https://drive.google.com/uc?id=1a-B_c&export=download"),
            (" https://drive.google.com/open?usp=x&id=1aB\n", "https://drive.google.com/uc?id=1aB&export=download"),
            (
                "https://drive.google.com/file/d/1aB/view?resourcekey=0-k",
                "https://drive.google.com/uc?id=1aB&export=download&resourcekey=0-k",
            ),
            ("https://www.dropbox.com/s/ab12/my.photo%20%D0%B6.jpg?dl=0", "https://dl.dropboxusercontent.com/s/ab12/my.photo%20%D0%B6.jpg?dl=1"),
            (
                "https://www.dropbox.com/scl/fi/ab12/a.pdf?rlkey=k1&st=z&dl=0",
                "https://dl.dropboxusercontent.com/scl/fi/ab12/a.pdf?rlkey=k1&st=z&dl=1",
            ),
            ("https://imgur.com/AbCd123", "https://i.imgur.com/AbCd123.jpeg"),
            ("https://imgur.com/my-cat-AbCd123", "https://i.imgur.com/AbCd123.jpeg"),
            ("https://imgur.com/Ab\r\nCd123", "https://i.imgur.com/AbCd123.jpeg"),
        ] {
            assert_eq!(link(copied), expected);
        }
    }

    #[test]
    fn direct_links_stay() {
        for copied in [
            "https://drive.google.com/uc?id=1aB&export=download",
            "https://dl.dropboxusercontent.com/s/a/b.png",
            "https://i.imgur.com/AbCd123.png",
        ] {
            assert_eq!(direct(copied), Ok(Found::Already), "{copied}");
        }
    }

    #[test]
    fn other_text_is_refused() {
        let long = "ж🙂".repeat(50_000);
        for copied in ["", "Привет 🙂", "https://example.com/s/a/b", "https://drive.google.com.evil.org/file/d/a", "ftp://imgur.com/abcde", &long] {
            assert_eq!(direct(copied), Err(NOTHING.into()));
        }
        for (copied, part) in [
            ("https://drive.google.com/drive/folders/1", "folders"),
            ("https://drive.google.com/file/d/", "not a share link"),
            ("https://drive.google.com/open?id=a%26b", "not a share link"),
            ("https://www.dropbox.com/scl/fo/a/b", "folders"),
            ("https://www.dropbox.com/home", "not a share link"),
            ("https://imgur.com/a/AbCd1", "albums"),
            ("https://imgur.com/", "not a share link"),
        ] {
            assert!(direct(copied).is_err_and(|error| error.contains(part)), "{copied}");
        }
    }
}
