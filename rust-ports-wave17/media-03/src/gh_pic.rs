//! Puts the picture from the clipboard into a GitHub repository and gives its public address.
//!
//! An upload publishes the picture, so each one is confirmed first and sent once.
use crate::{
    files,
    kit::{self, text, After, App, Fault, View},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use std::{io::Read, path::Path};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

/// jsDelivr serves files of up to 20 MB from GitHub.
const MOST: usize = 20 * 1024 * 1024;

struct Uploader {
    payload: Value,
}

/// Where pictures go, from the settings.
#[derive(Debug, PartialEq)]
struct Target {
    owner: String,
    repo: String,
    folder: String,
    committer: String,
    email: String,
}

impl Target {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let value = |name: &str| kit::preference(payload, name);
        let missing = |what: &str| Fault::setup("Settings Are Incomplete", format!("Enter {what} in the extension settings."));
        let plain = |name: &str| !name.is_empty() && name != "." && name != ".." && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
        let target = Self { owner: value("owner"), repo: value("repo"), folder: folder(&value("path")), committer: value("committer"), email: value("email") };
        if !plain(&target.owner) {
            return Err(missing("the GitHub user or organisation that owns the repository"));
        }
        if !plain(&target.repo) {
            return Err(missing("the name of the repository, without its owner"));
        }
        if target.email.is_empty() {
            return Err(missing("the mail address for the commit"));
        }
        let committer = if target.committer.is_empty() { target.owner.clone() } else { target.committer };
        Ok(Self { committer, ..target })
    }

    fn api(&self, path: &str) -> String {
        format!("https://api.github.com/repos/{}/{}/contents/{}", self.owner, self.repo, encoded(path))
    }

    fn public(&self, path: &str) -> String {
        format!("https://cdn.jsdelivr.net/gh/{}/{}/{}", self.owner, self.repo, encoded(path))
    }
}

/// The folder in the repository, without empty or climbing parts and with a slash at its end.
fn folder(raw: &str) -> String {
    raw.split(['/', '\\']).map(str::trim).filter(|part| !matches!(*part, "" | "." | "..")).map(|part| format!("{part}/")).collect()
}

fn encoded(path: &str) -> String {
    path.split('/').map(|part| sdk::encode_component(part).replace("%3A", ":").replace('(', "%28").replace(')', "%29")).collect::<Vec<_>>().join("/")
}

struct Picture {
    bytes: Vec<u8>,
    kind: &'static str,
    /// How the question describes it.
    origin: String,
}

/// The usual file ending for a picture, from its first bytes.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..] => "bmp",
        [b'I', b'I', 0x2a, 0, ..] | [b'M', b'M', 0, 0x2a, ..] => "tif",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f', ..] => "avif",
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', b'i', b'c', ..] => "heic",
        _ => return None,
    })
}

fn open(path: &Path) -> Result<Picture, String> {
    let file = std::fs::File::open(path).map_err(|_| "The copied file could not be read")?;
    let mut bytes = vec![];
    file.take(MOST as u64 + 1).read_to_end(&mut bytes).map_err(|_| "The copied file could not be read")?;
    let kind = sniff(&bytes).ok_or("The copied file is not a picture")?;
    Ok(Picture { bytes, kind, origin: format!("The picture \"{}\"", files::name(path)) })
}

/// The picture on the clipboard, or the picture file that was copied. The app does not say which
/// file is on the clipboard, so it is taken from the selection it was copied from.
async fn picture(ctx: &ExtensionContext) -> Result<Picture, Fault> {
    let nothing = |message: &str| Fault::titled("No Picture on the Clipboard", message);
    if let Ok(reply) = ctx.host("host.clipboard.read", json!({"format": "image"})).await {
        if let Some(bytes) = STANDARD.decode(text(&reply, "data")).ok().filter(|bytes| !bytes.is_empty()) {
            let kind = sniff(&bytes).ok_or_else(|| nothing("The clipboard holds a picture in an unknown format."))?;
            return Ok(Picture { bytes, kind, origin: "The picture on the clipboard".into() });
        }
    }
    let content = ctx.host("host.clipboard.read", json!({"format": "content"})).await.unwrap_or_default();
    if content["hasFiles"] == true {
        return match files::selected(ctx, false).await.as_slice() {
            [one] => {
                let path = one.clone();
                Ok(kit::blocking(move || open(&path)).await.map_err(|error| nothing(&error))?)
            }
            _ => Err(nothing("A copied file can be uploaded while it is the only file selected in its folder. Select it, or copy the picture itself, then try again.")),
        };
    }
    Err(nothing("Copy a picture, for example a screenshot, then try again."))
}

fn explain(status: u16) -> Fault {
    let token = "Check the token in the extension settings: it needs write access to the contents of this repository.";
    match status {
        401 => Fault::setup("Token Not Accepted", format!("GitHub did not accept the token. {token}")),
        403 => Fault::setup("Not Allowed", format!("GitHub refused the upload. {token}")),
        404 => Fault::setup("Repository Not Found", format!("GitHub found no such repository for this token. {token}")),
        409 | 422 => Fault::titled("Not Uploaded", "GitHub could not add the file. Another change may have come in at the same moment, or a file of this name exists. Try again."),
        _ => kit::refused(status, "GitHub"),
    }
}

impl Uploader {
    /// Asks, then uploads. `None` when the user said no.
    async fn upload(&self, ctx: &ExtensionContext) -> Result<Option<String>, Fault> {
        let Some(token) = kit::key_from(&self.payload, "githubToken") else {
            return Err(Fault::setup("GitHub Token Needed", "Enter a GitHub token with write access to the contents of your repository in the extension settings.").page("Create a Token", "https://github.com/settings/personal-access-tokens/new"));
        };
        let target = Target::new(&self.payload)?;
        let picture = picture(ctx).await?;
        if picture.bytes.len() > MOST {
            return Err(Fault::titled("Picture Too Large", "Pictures of up to 20 MB can be uploaded."));
        }
        let path = format!("{}{}.{}", target.folder, chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"), picture.kind);
        let question = format!(
            "{} ({}, {}) goes to GitHub, into the repository {}/{} as {path}. In a public repository everybody can see it.",
            picture.origin, picture.kind.to_uppercase(), kit::bytes(&json!(picture.bytes.len())), target.owner, target.repo
        );
        if !kit::confirm(ctx, "Upload this picture?", &question, "Upload").await? {
            return Ok(None);
        }
        let body = json!({
            "message": "Upload by GHPic.",
            "committer": {"name": target.committer, "email": target.email},
            "content": STANDARD.encode(&picture.bytes),
        });
        let request = Request::new(Method::PUT, target.api(&path)).bearer(&token).header("Accept", "application/vnd.github+json").body(Body::Json(body)).timeout(120);
        let reply = request.send().await.map_err(|error| Fault::titled("Upload Not Confirmed", format!("{error} The picture may have arrived all the same. Look into the repository before you try again.")))?;
        if !reply.ok() {
            return Err(explain(reply.status));
        }
        Ok(Some(target.public(&path)))
    }
}

impl App for Uploader {
    fn home(&self) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !text(screen, "url").is_empty() {
            return Ok(());
        }
        screen["url"] = json!(self.upload(ctx).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let url = text(screen, "url");
        if url.is_empty() {
            let again = view.action("Upload Picture", "refresh", Value::Null);
            let empty = ui::empty("List.EmptyView", "Not Uploaded", "Nothing was sent.", &[again]);
            return ("GHPic".into(), ui::node("List", json!({}), vec![empty]));
        }
        let markdown = kit::copy(view, "Copy as Markdown", &format!("![]({url})"), "Copied as Markdown");
        let address = kit::copy(view, "Copy URL", url, "Copied the URL");
        let show = view.action("Open in Browser", "open", url);
        let rows = vec![
            kit::row("markdown", "Copy as markdown", &format!("![]({url})"), "raycast-Clipboard", &[], vec![markdown.clone(), address.clone(), show.clone()]),
            kit::row("url", "Copy URL", url, "raycast-link", &[], vec![address, markdown, show]),
        ];
        ("Picture Uploaded".into(), ui::node("List", json!({"searchBarPlaceholder": "The address works for public repositories"}), rows))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Uploader { payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_comes_from_the_settings() {
        let of = |values: Value| Target::new(&json!({"preferences": values}));
        let target = of(json!({"owner": "o", "repo": "r.x", "email": "a@example.com", "path": "/мои фото//x\\../"})).unwrap();
        assert_eq!((target.folder.as_str(), target.committer.as_str()), ("мои фото/x/", "o"));
        assert_eq!(target.public("a b/2026-01-02T03:04:05.png"), "https://cdn.jsdelivr.net/gh/o/r.x/a%20b/2026-01-02T03:04:05.png");
        for bad in [json!({}), json!({"owner": "o/r", "repo": "r", "email": "a"}), json!({"owner": "o", "repo": "..", "email": "a"}), json!({"owner": "o", "repo": "r"})] {
            assert!(of(bad).unwrap_err().setup);
        }
        assert_eq!(folder(""), "");
    }

    #[test]
    fn only_pictures_are_taken() {
        assert_eq!(sniff(b"\x89PNG\r\n"), Some("png"));
        assert_eq!(sniff(b"\0\0\0\x20ftypavif"), Some("avif"));
        assert_eq!((sniff(b"MZ"), sniff(b""), sniff(b"<svg")), (None, None, None));
    }
}
