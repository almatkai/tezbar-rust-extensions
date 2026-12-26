//! Send to E-Reader: hands one book to the website that an e-reader is waiting on.
//!
//! The service of the original, send.djazz.se, moved to bookdrop.cc and only sends requests on from
//! its old address. The file is sent once and never again by itself.
use crate::kit::{self, text, After, App, Errors, Fault, Page, View};
use crate::net::{self, Service};
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::{Body, Request};

const UPLOAD: &str = "https://bookdrop.cc/upload";
/// The website's own limit.
const LARGEST: u64 = 50 * 1024 * 1024;
/// The app ends a command after 300 seconds.
const LONGEST: u64 = 280;

/// Id, label, and whether it is ticked at first.
const OPTIONS: [(&str, &str, &str, bool); 4] = [
    ("kepubify", "kepubify", "Convert to Kobo format (with Kepubify)", true),
    ("kindlegen", "kindlegen", "Convert to Kindle format (with KindleGen)", true),
    ("cropMargins", "pdfcropmargins", "Crop PDF margins", false),
    ("transliterate", "transliteration", "Transliterate filename", false),
];

struct Sender;

/// The key on the screen of the e-reader.
fn key(raw: &str) -> Option<String> {
    let key = raw.trim();
    (key.len() == 4 && key.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| key.to_ascii_uppercase())
}

fn seconds(raw: &str) -> Option<u64> {
    raw.trim().parse::<u64>().ok().filter(|seconds| (1..=LONGEST).contains(seconds))
}

/// The name of the file as the header of the request can hold it.
fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.chars().map(|c| if c.is_control() { '_' } else { c }).collect()
}

/// Reads the book. Everything that would make the website refuse it is found out first.
async fn book(raw: &str) -> Result<(String, Vec<u8>), String> {
    let path = Path::new(raw);
    let gone = |_| "This file cannot be read. Choose it again.".to_owned();
    let about = tokio::fs::metadata(path).await.map_err(gone)?;
    if !about.is_file() {
        return Err("Choose a file, not a folder".into());
    }
    let too_large = || "This file is larger than 50 MB, which is the most that bookdrop.cc takes".to_owned();
    if about.len() > LARGEST {
        return Err(too_large());
    }
    let bytes = tokio::fs::read(path).await.map_err(gone)?;
    match bytes.len() {
        0 => Err("This file is empty".into()),
        size if u64::try_from(size).map_or(true, |size| size > LARGEST) => Err(too_large()),
        _ => Ok((name(path), bytes)),
    }
}

/// What the website did with the book.
fn told(answer: &Value) -> String {
    let (file, device, tool) = (kit::line(text(answer, "filename")), kit::line(text(answer, "device")), kit::line(text(answer, "conversionTool")));
    let file = if file.is_empty() { "The book".to_owned() } else { file };
    let device = if device.is_empty() { "e-reader".to_owned() } else { device };
    let tool = if tool.is_empty() { String::new() } else { format!(", converted with {tool}") };
    format!("{file} is ready on your {device}{tool}")
}

async fn send(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let mut errors: Errors = vec![];
    let files = kit::entries(payload, "bookFile");
    let read = match files.as_slice() {
        [] => Err("Choose the book to send".to_owned()),
        [one] => book(one).await,
        _ => Err("Choose one file only".to_owned()),
    };
    if let Err(error) = &read {
        errors.push(("bookFile".into(), error.clone()));
    }
    let key = key(kit::entry(payload, "key"));
    if key.is_none() {
        errors.push(("key".into(), "The key has 4 letters or digits".into()));
    }
    let limit = seconds(kit::entry(payload, "timeout"));
    if limit.is_none() {
        errors.push(("timeout".into(), format!("Enter a number of seconds from 1 to {LONGEST}")));
    }
    kit::check(screen, errors)?;
    let (Ok((name, bytes)), Some(key), Some(limit)) = (read, key, limit) else { return Err(Fault::unknown()) };

    let mut form = Form::new().text("key", key);
    for (id, field, ..) in OPTIONS {
        // The website only looks whether a field is there, not at what it says.
        if kit::ticked(payload, id) {
            form = form.text(field, "on");
        }
    }
    // The website reads the fields in their order and needs the key before the file.
    let part = Part::bytes(bytes).file_name(name).mime_str("application/octet-stream").map_err(|_| "The file could not be prepared")?;
    let request = Request::new(reqwest::Method::POST, UPLOAD)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Accept", "application/json")
        .timeout(limit)
        .body(Body::Multipart(form.part("file", part)));
    let service = Service { name: "bookdrop.cc", reason: |answer| answer["error"].as_str().map(str::to_owned), secret: String::new() };
    let look = "Look at your e-reader before you send it again.";
    let reply = request.send().await.map_err(|error| net::unsure(&error, look))?;
    let answer = reply.json().unwrap_or(Value::Null);
    if reply.ok() {
        return Ok(After::Done("Book Sent".into(), told(&answer)));
    }
    if let Some(reason) = service.said(&answer) {
        return Err(Fault::titled("Not Sent", reason));
    }
    Err(match reply.status {
        500..=599 => net::unsure(&service.refused(&reply).message, look),
        300..=399 => Fault::titled("Not Sent", "bookdrop.cc has moved to another address. The book was not sent there."),
        401 | 403 => Fault::titled("Not Sent", "bookdrop.cc refused the book."),
        413 => Fault::titled("Not Sent", "bookdrop.cc found the file too large."),
        _ => service.refused(&reply),
    })
}

impl App for Sender {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let choose = json!({"allowMultipleSelection": false, "canChooseFiles": true, "canChooseDirectories": false});
        let mut fields = vec![
            kit::field("FilePicker", "bookFile", "Book File", screen, json!([]), choose),
            kit::input("key", "E-Reader Key", screen, "", "The 4 characters on the screen of your e-reader"),
        ];
        for (id, _, label, on) in OPTIONS {
            fields.push(kit::field("Checkbox", id, "", screen, json!(on), json!({"label": label})));
        }
        fields.push(kit::input("timeout", "Timeout (seconds)", screen, "60", "60"));
        fields.push(kit::describe("Key", "Open https://bookdrop.cc in the browser of your e-reader to get the key."));
        fields.push(kit::describe("Note", "The book is uploaded to bookdrop.cc, the new address of send.djazz.se. It can have 50 MB at most."));
        let send = view.submit("Send", "send", Value::Null);
        Page::new("Send to E-Reader", kit::form(fields, vec![send]))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "send" => send(payload, screen).await,
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sender, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_times_are_checked() {
        assert_eq!(key(" ab3x "), Some("AB3X".into()));
        for bad in ["", "abc", "abcde", "a b1", "ключ", "аб"] {
            assert_eq!(key(bad), None, "{bad}");
        }
        assert_eq!((seconds(" 60 "), seconds("280"), seconds("281"), seconds("0"), seconds("x"), seconds("-1")), (Some(60), Some(280), None, None, None, None));
    }

    #[test]
    fn answers_become_a_sentence() {
        assert_eq!(told(&json!({"filename": "Книга.kepub.epub", "device": "Kobo", "conversionTool": "Kepubify"})), "Книга.kepub.epub is ready on your Kobo, converted with Kepubify");
        assert_eq!(told(&Value::Null), "The book is ready on your e-reader");
    }

    #[tokio::test]
    async fn only_books_that_fit_are_read() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Книга 1.epub");
        std::fs::write(&path, b"PK").unwrap();
        assert_eq!(book(path.to_str().unwrap()).await, Ok(("Книга 1.epub".into(), b"PK".to_vec())));
        std::fs::write(&path, b"").unwrap();
        assert!(book(path.to_str().unwrap()).await.unwrap_err().contains("empty"));
        // A sparse file takes no room on the disk.
        std::fs::File::create(&path).unwrap().set_len(LARGEST + 1).unwrap();
        assert!(book(path.to_str().unwrap()).await.unwrap_err().contains("50 MB"));
        assert!(book(temp.path().to_str().unwrap()).await.unwrap_err().contains("folder"));
        assert!(book(temp.path().join("gone").to_str().unwrap()).await.is_err());
    }
}
