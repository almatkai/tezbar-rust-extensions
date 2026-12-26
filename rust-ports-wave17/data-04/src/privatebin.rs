//! Encrypts a text on this computer and stores it on a PrivateBin server.
mod sealed;

use crate::{
    input,
    kit::{self, given, ticked, After, App, Fault, Page, View},
    server::Server,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use sealed::{Chance, Options};
use serde_json::{json, Value};
use std::{path::Path, sync::LazyLock};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

/// A usual server takes 10 MB; one with more room should be able to use it.
const FILE_LIMIT: u64 = 20 * 1024 * 1024;

const TERMS: [(&str, &str); 8] = [
    ("5min", "5 minutes"), ("10min", "10 minutes"), ("1hour", "1 hour"), ("1day", "1 day"), ("1week", "1 week"), ("1month", "1 month"), ("1year", "1 year"),
    ("never", "Never"),
];
const FORMATS: [(&str, &str); 3] = [("plaintext", "Plain Text"), ("syntaxhighlighting", "Source Code"), ("markdown", "Markdown")];

/// Headings, lists, links, emphasis and code.
static MARKDOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^#{1,6}\s.+|^[-*+]\s.+|^[0-9]+\.\s.+|\[.+\]\(.+\)|\*{1,2}[^*]+\*{1,2}|_{1,2}[^_]+_{1,2}|`{1,3}[^`]+`{1,3}").expect("a fixed pattern")
});

/// Eight characters without the ones that look like others.
fn password() -> Result<String, String> {
    let letters: Vec<char> = ('A'..='Z').chain('a'..='z').chain('2'..='9').filter(|c| !matches!(c, 'I' | 'O' | 'l')).collect();
    (0..8).map(|_| Ok(letters[input::below(letters.len())?])).collect()
}

fn mime(name: &str) -> &'static str {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
    match ending.as_str() {
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/x-wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// The name of the file and its content as a data address.
async fn attachment(path: &str) -> Result<(String, String), String> {
    let gone = "The attached file can no longer be read. Choose it again.";
    let about = tokio::fs::metadata(path).await.map_err(|_| gone)?;
    if !about.is_file() {
        return Err("Attach a file, not a folder".into());
    }
    if about.len() > FILE_LIMIT {
        return Err("The attached file is larger than 20 MB".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| gone)?;
    let name = Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    Ok((format!("data:{};base64,{}", mime(&name), STANDARD.encode(bytes)), name))
}

/// Sends the encrypted paste and gives back its id.
async fn store(server: &Server, body: Value) -> Result<String, Fault> {
    let request = web::Request::post(format!("{}/", server.base), body).header("X-Requested-With", "JSONHttpRequest").timeout(90);
    let failed = |message: String| Fault::titled("Paste Not Created", message);
    let reply = server.allow(request).send().await.map_err(|error| failed(format!("{error} The paste may have been stored, but without its link nobody can read it.")))?;
    let answer = reply.json().unwrap_or_default();
    let said = ui::clean_line(text(&answer, "message"), 300);
    if !said.is_empty() && answer["status"] != 0 {
        return Err(failed(format!("The server said: {said}")));
    }
    match reply.status {
        200..=299 => {}
        300..=399 => return Err(failed("The server sends requests on to another address. Enter that address in the settings.".into())),
        413 => return Err(failed("This is more than the server accepts.".into())),
        429 => return Err(failed("The server limits how often pastes can be created. Wait a moment, then try again.".into())),
        status => return Err(failed(format!("The server answered with HTTP {status}."))),
    }
    let id = text(&answer, "id");
    if answer["status"] != 0 || id.is_empty() || id.len() > 100 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(failed("The answer did not come from a PrivateBin server. Check the address in the settings.".into()));
    }
    Ok(id.to_owned())
}

struct PrivateBin;

impl PrivateBin {
    async fn create(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let preferences = &payload["preferences"];
        let server = Server::read(text(preferences, "url"), "PrivateBin")?;
        let known = |options: &[(&str, &str)], id: &str| options.iter().any(|(value, _)| *value == given(payload, id));
        let paste = text(&payload["formValues"], "pasteData");
        let mut errors = vec![];
        if paste.is_empty() {
            errors.push(("pasteData", "Enter the text of the paste".to_owned()));
        }
        if !known(&TERMS, "expire") {
            errors.push(("expire", "Choose an expiration".into()));
        }
        if !known(&FORMATS, "format") {
            errors.push(("format", "Choose a format".into()));
        }
        let files = kit::chosen(payload, "attachment");
        if files.len() > 1 {
            errors.push(("attachment", "Only one file can be attached".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let mut data = json!({"paste": paste});
        if let (Some(path), Some(fields)) = (files.first(), data.as_object_mut()) {
            let (content, name) = attachment(path).await?;
            fields.insert("attachment".into(), json!(content));
            fields.insert("attachment_name".into(), json!(name));
        }
        let secret = text(&payload["formValues"], "password").to_owned();
        let chance = Chance::draw()?;
        let key = sealed::base58(&chance.key);
        let (format, expire) = (given(payload, "format").to_owned(), given(payload, "expire").to_owned());
        let burn = ticked(payload, "burnAfterRead");
        let protected = secret.clone();
        let work = move || sealed::seal(&chance, &data, &Options { password: &protected, format: &format, burn, expire: &expire });
        let body = tokio::task::spawn_blocking(work).await.map_err(|_| "The paste could not be encrypted")??;
        let id = store(&server, body).await?;
        let mut share = format!("{}/?{id}#{key}", server.base);
        let with_password = !secret.is_empty() && preferences["includePassword"] != false;
        if with_password {
            share += &format!("\nPassword: {secret}");
        }
        let copied = input::copy(ctx, &share).await.is_ok();
        let term = TERMS.iter().find(|(value, _)| *value == given(payload, "expire")).map_or("", |(_, title)| title);
        let done = json!({
            "kind": "done", "share": share, "server": Value::Null, "place": server.base, "term": term, "burn": burn, "copied": copied,
            "password": if secret.is_empty() { "None" } else if with_password { "Copied with the link" } else { "Not copied; tell it separately" },
        });
        let title = if copied { "Share link copied" } else { "Paste created" };
        Ok(After::Next(done, title.into(), if copied { "" } else { "The clipboard is busy. Use Copy Link." }.into()))
    }
}

impl App for PrivateBin {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "form", "url": payload["preferences"]["url"], "format": "plaintext", "include": payload["preferences"]["includePassword"] != false})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "form" { Server::read(text(screen, "url"), "PrivateBin").map(drop) } else { Ok(()) }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "done" {
            let markdown = format!(
                "# Paste Created\n\n{} It holds the key: whoever has it can read the paste, and without it nobody can, not even the server.",
                if screen["copied"] == true { "The link is on the clipboard." } else { "The link is ready to copy." },
            );
            let burn = if screen["burn"] == true { "After the first reading" } else { "No" };
            let facts = vec![
                kit::fact("Server", text(screen, "place")),
                kit::fact("Expires", text(screen, "term")),
                kit::fact("Deleted Early", burn),
                kit::fact("Password", text(screen, "password")),
            ];
            let actions = vec![kit::copy(view, "Copy Link", text(screen, "share"), "Copied the link"), view.action("Create Another Paste", "again", Value::Null)];
            return Page::new("Paste Created", kit::detail(&markdown, facts, actions));
        }
        let options = |all: &[(&str, &str)]| all.iter().map(|(value, title)| json!([value, title])).collect::<Vec<_>>();
        let typed = kit::live(view, "typed");
        let chosen = kit::live(view, "format");
        // A generated password goes into the field once; what is typed there later stays.
        let secret = match screen["generated"].as_str() {
            Some(generated) => json!({"placeholder": "Optional", "value": generated}),
            None => json!({"placeholder": "Optional"}),
        };
        let fields = vec![
            kit::field("TextArea", "pasteData", "Your Data", screen, json!(""), json!({"actionId": typed, "required": true})),
            kit::field("PasswordField", "password", "Password", screen, json!(""), secret),
            kit::field("Dropdown", "expire", "Expiration", screen, json!("1day"), json!({"options": options(&TERMS)})),
            kit::field("Dropdown", "format", "Format", screen, json!("plaintext"), json!({"options": options(&FORMATS), "actionId": chosen, "value": screen["format"]})),
            kit::field("Checkbox", "burnAfterRead", "", screen, json!(false), json!({"label": "Burn after reading"})),
            kit::field("FilePicker", "attachment", "Attachment", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false})),
        ];
        let generate = if screen["include"] == true { "Generate Password" } else { "Generate and Copy Password" };
        let actions = vec![view.submit("Create Paste and Copy Link", "create", Value::Null), view.action(generate, "generate", Value::Null)];
        Page::new("Create Paste", kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let generated = screen["generated"].take();
        match verb {
            "typed" => {
                screen["generated"] = generated;
                if screen["format"] != "plaintext" || !MARKDOWN.is_match(text(&payload["formValues"], "value")) {
                    return Ok(After::Stay);
                }
                screen["format"] = json!("markdown");
                Ok(After::Said("Markdown detected".into(), "The format was changed".into()))
            }
            "format" => {
                screen["format"] = json!(given(payload, "value"));
                Ok(After::Redraw)
            }
            "generate" => {
                let password = password()?;
                screen["generated"] = json!(password);
                if screen["include"] == true {
                    return Ok(After::Said("Password created".into(), String::new()));
                }
                input::copy(ctx, &password).await?;
                Ok(After::Said("Password created and copied".into(), String::new()))
            }
            "again" => {
                *screen = self.home(payload);
                Ok(After::Redraw)
            }
            _ => Self::create(ctx, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&PrivateBin, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_is_recognized() {
        for text in ["# Title", "a\n- point", "1. first", "see [a](b)", "**bold**", "_it_", "`code`", "x\n## Мир"] {
            assert!(MARKDOWN.is_match(text), "{text}");
        }
        for text in ["", "plain text", "#tag", "2 * 3", "-5", "a_b", "[x]"] {
            assert!(!MARKDOWN.is_match(text), "{text}");
        }
    }

    #[test]
    fn passwords_are_easy_to_read_out() {
        for _ in 0..50 {
            let password = password().unwrap();
            assert!(password.len() == 8 && password.bytes().all(|b| b.is_ascii_alphanumeric() && !b"IOl01".contains(&b)), "{password}");
        }
        assert_eq!([mime("A.PNG"), mime("x"), mime("Мир.txt"), mime("a.tar.gz")], ["image/png", "application/octet-stream", "text/plain", "application/gzip"]);
    }
}
