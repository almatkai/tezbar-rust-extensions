//! npm Claimer: reserve a package name by publishing a tiny placeholder.
//!
//! The package is built in memory and sent to the registry directly, so neither Node nor npm is
//! needed and the token never reaches a file or a command line.
use crate::kit::{self, text, After, App, Fault, Page, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Map, Value};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const REGISTRY: &str = "https://registry.npmjs.org";
const TOKENS: &str = "https://www.npmjs.com/settings/~/tokens";
const VERSION: &str = "0.0.1-alpha.1";
const DESCRIPTION: &str = "Placeholder that reserves this name for a future release.";

struct Claimer;

fn plain(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with(['.', '_'])
        && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._".contains(&b))
}

/// npm's rules for new names.
fn check_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("Enter a package name");
    }
    if name.len() > 214 {
        return Err("A package name can have at most 214 characters");
    }
    let good = match name.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, rest)| plain(scope) && plain(rest)),
        None => plain(name),
    };
    if !good {
        return Err("Use lowercase letters, digits, hyphens, dots and underscores, such as my-package or @me/my-package");
    }
    if matches!(name, "node_modules" | "favicon.ico") {
        return Err("npm does not allow this name");
    }
    Ok(())
}

fn address(name: &str) -> String {
    format!("{REGISTRY}/{}", name.replace('/', "%2f"))
}

/// One file of a tar archive.
fn tar_entry(archive: &mut Vec<u8>, name: &str, body: &[u8]) {
    let mut header = [0u8; 512];
    let mut put = |at: usize, value: &str| header[at..at + value.len()].copy_from_slice(value.as_bytes());
    put(0, name);
    put(100, "0000644\0");
    put(108, "0000000\0");
    put(116, "0000000\0");
    put(124, &format!("{:011o}\0", body.len()));
    // npm's own fixed date: 1985-10-26T08:15:00Z.
    put(136, &format!("{:011o}\0", 499_162_500));
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\x0000");
    let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    archive.extend_from_slice(&header);
    archive.extend_from_slice(body);
    archive.resize(archive.len().next_multiple_of(512), 0);
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg()))
    })
}

/// A gzip file made of uncompressed blocks: the archive is only a few kilobytes.
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    let mut blocks = bytes.chunks(0xffff).peekable();
    while let Some(block) = blocks.next() {
        let length = block.len() as u16;
        out.push(u8::from(blocks.peek().is_none()));
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&(!length).to_le_bytes());
        out.extend_from_slice(block);
    }
    out.extend_from_slice(&crc32(bytes).to_le_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out
}

fn manifest(name: &str) -> Value {
    json!({"name": name, "version": VERSION, "description": DESCRIPTION, "main": "index.js", "license": "MIT"})
}

fn tarball(name: &str) -> Vec<u8> {
    let mut archive = vec![];
    tar_entry(&mut archive, "package/package.json", format!("{:#}\n", manifest(name)).as_bytes());
    tar_entry(&mut archive, "package/index.js", b"// placeholder\n");
    archive.resize(archive.len() + 1024, 0);
    gzip(&archive)
}

/// What `npm publish --access public --tag reserved` sends.
fn publication(name: &str) -> Value {
    let archive = tarball(name);
    let file = format!("{name}-{VERSION}.tgz");
    let short = name.rsplit('/').next().unwrap_or(name);
    let mut version = manifest(name);
    version["_id"] = json!(format!("{name}@{VERSION}"));
    version["dist"] = json!({
        "integrity": format!("sha512-{}", STANDARD.encode(Sha512::digest(&archive))),
        "shasum": format!("{:x}", Sha1::digest(&archive)),
        "tarball": format!("{REGISTRY}/{name}/-/{short}-{VERSION}.tgz"),
    });
    let attachment = json!({
        "content_type": "application/octet-stream", "data": STANDARD.encode(&archive), "length": archive.len(),
    });
    json!({
        "_id": name, "name": name, "description": DESCRIPTION, "access": "public",
        "dist-tags": {"reserved": VERSION},
        "versions": Map::from_iter([(VERSION.to_owned(), version)]),
        "_attachments": Map::from_iter([(file, attachment)]),
    })
}

/// The registry's own explanation, without the token should it ever be repeated there.
fn reason(reply: &web::Reply, token: &str) -> String {
    let data = reply.json().unwrap_or_default();
    let said = [text(&data, "error"), text(&data, "message")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    ui::clean_line(&said.replace(token, "…"), 300)
}

fn wants_code(reply: &web::Reply) -> bool {
    let asked = reply.header("www-authenticate").unwrap_or_default().to_lowercase();
    asked.split([',', ' ']).any(|word| word == "otp") || reply.text().to_lowercase().contains("one-time pass")
}

async fn publish(name: &str, token: &str, code: &str, screen: &mut Value) -> Result<(), Fault> {
    let mut request = web::Request::new(Method::PUT, address(name))
        .body(web::Body::Json(publication(name)))
        .bearer(token)
        .header("npm-command", "publish")
        .header("npm-auth-type", "legacy")
        .timeout(60);
    if !code.is_empty() {
        request = request.header("npm-otp", code);
    }
    const UNSURE: &str = "The package may have been published anyway. Look at npmjs.com before trying again.";
    let failed = |message: String| Fault::titled("Could Not Claim the Package", message);
    // Sent once. Without an answer nobody knows whether it happened.
    let reply = request.send().await.map_err(|error| failed(format!("{error} {UNSURE}")))?;
    let said = reason(&reply, token);
    let because = |fallback: &str| if said.is_empty() { fallback.to_owned() } else { said.clone() };
    match reply.status {
        200..=299 => Ok(()),
        401 if wants_code(&reply) => {
            let message = if code.is_empty() {
                "npm asks for a one-time password. Enter the code from your authenticator app."
            } else {
                "npm did not accept this one-time password. Enter a new code."
            };
            Err(kit::invalid(screen, "otp", message))
        }
        401 => Err(Fault::titled("npm Rejected the Token", "Check the npm token in the extension settings.")),
        402 | 403 => Err(Fault::titled("npm Refused the Name", because("The name is taken or restricted, or the token may not publish."))),
        409 => Err(Fault::titled("The Name Is Taken", because("This package already exists."))),
        429 => Err(failed("npm is limiting requests. Try again in a few minutes.".into())),
        500..=599 => Err(failed(format!("npm is having problems (HTTP {}). {UNSURE}", reply.status))),
        status => Err(failed(because(&format!("npm answered with HTTP {status}.")))),
    }
}

impl App for Claimer {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, _: &mut Value) -> Result<(), Fault> {
        if kit::preference(payload, "npmToken").is_empty() {
            let message = "Create an npm access token that may publish packages and add it in the extension settings.";
            return Err(Fault::setup("An npm Token Is Needed", message, Some(("Create a Token", TOKENS))));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "claimed" {
            let name = text(screen, "name");
            let page = format!("https://www.npmjs.com/package/{name}");
            let actions = vec![
                view.action("Open on npm", "open", page.as_str()),
                kit::copy(view, "Copy Package Name", name, "Copied the name"),
                view.action("Claim Another Name", "back", Value::Null),
            ];
            let shown = ui::escape_markdown(name);
            let markdown = format!("# {shown} is yours\n\nVersion {} is published on npm as a placeholder.", ui::escape_markdown(VERSION));
            return Page::new("Package Claimed", kit::detail(&markdown, &[], actions));
        }
        let claim = view.submit("Claim Package", "claim", Value::Null);
        let children = vec![
            kit::field("TextField", "packageName", "Package Name", screen, "", json!({"placeholder": "my-awesome-package"})),
            kit::field("TextField", "otp", "OTP Code", screen, "", json!({"placeholder": "123456"})),
            kit::describe("", "The code is only needed when two-factor authentication is on. The name is checked first, and nothing is published before you confirm."),
        ];
        Page::new("Claim npm Package", kit::form(children, vec![claim]))
    }

    async fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        _data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> Result<After, Fault> {
        if verb != "claim" {
            return Ok(After::Redraw);
        }
        kit::typed(screen, payload);
        let name = text(&payload["formValues"], "packageName").trim().to_owned();
        let code = text(&payload["formValues"], "otp").replace(' ', "");
        // A code works once, so it is not offered again.
        screen["values"]["otp"] = json!("");
        check_name(&name).map_err(|message| kit::invalid(screen, "packageName", message))?;
        if code.len() > 64 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(kit::invalid(screen, "otp", "A one-time password has only digits or letters"));
        }
        let token = kit::preference(payload, "npmToken");
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Fault::titled("Check the npm Token", "The token in the extension settings is not usable."));
        }
        let found = web::Request::new(Method::HEAD, address(&name)).send().await;
        match found.map_err(|error| Fault::titled("Could Not Check the Name", error))?.status {
            404 => {}
            200..=299 => return Err(kit::invalid(screen, "packageName", format!("{name} is already taken on npm"))),
            status => {
                let message = format!("npm answered with HTTP {status}. Nothing was published. Try again later.");
                return Err(Fault::titled("Could Not Check the Name", message));
            }
        }
        let question = format!(
            "{name} is free. This publishes version {VERSION} as a public placeholder with your npm account. npm only lets you remove a package under certain conditions."
        );
        if !kit::confirm(ctx, &format!("Publish {name} to npm?"), &question, "Publish").await? {
            return Ok(After::Stay);
        }
        publish(&name, token, &code, screen).await?;
        *screen = self.home(payload);
        Ok(After::Push(json!({"kind": "claimed", "name": name})))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Claimer, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_rules_for_new_packages() {
        for good in ["a", "my-package", "@me/my.package", "x_1"] {
            assert_eq!(check_name(good), Ok(()), "{good}");
        }
        let long = "a".repeat(215);
        for bad in ["", "My-Package", "пакет", "a b", "@me", "@/x", "@me/", ".x", "_x", "a/b", "@a/b/c", "node_modules", "😀", &long] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert_eq!(address("@me/x"), "https://registry.npmjs.org/@me%2fx");
    }

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(gzip(b"").len(), 18);
    }

    #[test]
    fn large_input_is_split_into_blocks() {
        let packed = gzip(&vec![7u8; 0x1_0000]);
        assert_eq!(packed[10], 0, "the first block is not the last");
        assert_eq!(packed[10 + 5 + 0xffff], 1);
    }

    #[test]
    fn the_publication_describes_its_own_archive() {
        let sent = publication("@me/x");
        let file = &sent["_attachments"]["@me/x-0.0.1-alpha.1.tgz"];
        let archive = STANDARD.decode(text(file, "data")).unwrap();
        assert_eq!(file["length"], archive.len());
        let version = &sent["versions"][VERSION];
        assert_eq!(version["dist"]["shasum"], format!("{:x}", Sha1::digest(&archive)));
        assert_eq!(version["dist"]["tarball"], "https://registry.npmjs.org/@me/x/-/x-0.0.1-alpha.1.tgz");
    }
}
