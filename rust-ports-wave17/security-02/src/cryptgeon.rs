//! Cryptgeon: notes and files that are encrypted here and can be opened a limited number of
//! times or for a limited time.
//!
//! The format is that of Cryptgeon 2, so that its web page can open the note: AES-256-GCM, written
//! as the base64 of the mode's name, the nonce and the encrypted bytes with `--` between them. The
//! key is the hexadecimal part of the link behind `#`.
use crate::{
    kit::{self, array, describe, field, form, text, After, App, Call, Fault, Page, View},
    share,
};
use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PUBLIC: &str = "https://cryptgeon.org";
const MODE: &str = "AES-GCM";
/// Whatever a server allows, more than this does not fit into memory comfortably.
const LARGEST: u64 = 100 * 1024 * 1024;

fn seal(key: &[u8; 32], plain: &[u8]) -> Result<String, String> {
    let nonce = kit::random::<12>()?;
    let sealed = Aes256Gcm::new(key.into()).encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| "The content could not be encrypted")?;
    Ok([STANDARD.encode(MODE), STANDARD.encode(nonce), STANDARD.encode(sealed)].join("--"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The type a browser gives the file when it is saved from the page.
fn mime(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, end)| end.to_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "text/yaml",
        "pdf" => "application/pdf",
        "rtf" => "application/rtf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "7z" => "application/x-7z-compressed",
        "tar" => "application/x-tar",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        _ => "application/octet-stream",
    }
}

/// What a note holds before it is encrypted.
enum Content {
    Text(String),
    Files(Vec<PathBuf>),
}

/// The encrypted content of a note and the kind the server is told.
fn contents(key: &[u8; 32], content: Content, limit: u64) -> Result<(String, &'static str), String> {
    let files = match content {
        Content::Text(text) => return Ok((seal(key, text.as_bytes())?, "text")),
        Content::Files(files) => files,
    };
    let mut total = 0u64;
    for file in &files {
        let about = std::fs::metadata(file).map_err(|_| format!("{} cannot be read", name(file)))?;
        if !about.is_file() {
            return Err(format!("{} is a folder. Choose files only.", name(file)));
        }
        total = total.saturating_add(about.len());
    }
    // Base64 makes the content a third larger.
    if total > limit / 4 * 3 {
        return Err(format!("The files have {} together. This server takes about {}.", size(total), size(limit / 4 * 3)));
    }
    let mut sealed = vec![];
    for file in &files {
        let bytes = std::fs::read(file).map_err(|_| format!("{} cannot be read", name(file)))?;
        let shown = name(file);
        sealed.push(json!({"name": shown, "size": bytes.len(), "type": mime(&shown), "contents": seal(key, &bytes)?}));
    }
    Ok((Value::Array(sealed).to_string(), "file"))
}

fn name(file: &std::path::Path) -> String {
    file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "The file".into())
}

fn size(bytes: u64) -> String {
    let mut unit = 1u64;
    for label in ["B", "KB", "MB"] {
        if bytes / unit < 1_000 {
            return format!("{} {label}", bytes / unit);
        }
        unit *= 1_000;
    }
    format!("{} GB", bytes / unit)
}

/// "6 hours", "1 day 30 minutes".
fn period(minutes: u64) -> String {
    let parts = [(minutes / 1440, "day"), (minutes / 60 % 24, "hour"), (minutes % 60, "minute")];
    let parts: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n} {unit}{}", if *n == 1 { "" } else { "s" })).collect();
    if parts.is_empty() { "0 minutes".into() } else { parts.join(" ") }
}

/// How often or how long a note can be opened.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Limit {
    Views(u64),
    Minutes(u64),
}

impl Limit {
    fn words(self) -> String {
        match self {
            Self::Views(1) => "It can be opened once.".into(),
            Self::Views(n) => format!("It can be opened {n} times."),
            Self::Minutes(n) => format!("It can be opened for {}.", period(n)),
        }
    }
}

fn views(typed: &str, status: &Value) -> Result<Limit, String> {
    let views: u64 = typed.trim().parse().map_err(|_| "Enter a whole number")?;
    match status["max_views"].as_u64() {
        _ if views < 1 => Err("Enter at least 1".into()),
        Some(max) if views > max => Err(format!("This server allows at most {max}")),
        _ => Ok(Limit::Views(views)),
    }
}

fn moment(typed: &str) -> Option<DateTime<Local>> {
    let typed = typed.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(typed) {
        return Some(time.with_timezone(&Local));
    }
    let plain = typed.replace('T', " ");
    let day = || NaiveDate::parse_from_str(&plain, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0);
    let time = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"].iter().find_map(|format| NaiveDateTime::parse_from_str(&plain, format).ok()).or_else(day)?;
    Local.from_local_datetime(&time).latest()
}

fn expiration(typed: &str, now: i64, status: &Value) -> Result<Limit, String> {
    if typed.trim().is_empty() {
        return Err("Enter a date and a time".into());
    }
    let end = moment(typed).ok_or("Write it as year-month-day hour:minute, such as 2030-12-31 18:00")?;
    // Rounded up, so that the note does not end early.
    let minutes = end.timestamp_millis().saturating_sub(now).saturating_add(59_999).div_euclid(60_000);
    let minutes = u64::try_from(minutes).ok().filter(|m| *m > 0).ok_or("This moment has already passed")?;
    match status["max_expiration"].as_u64() {
        Some(max) if minutes > max => Err(format!("This server keeps notes for at most {}", period(max))),
        _ => Ok(Limit::Minutes(minutes)),
    }
}

async fn status(server: &str) -> Result<Value, Fault> {
    let reply = kit::read(|| web::Request::get(format!("{server}/api/status/")).allow_http().limit(256 * 1024)).await?;
    let status = kit::judge(reply, &share::host(server))?;
    let version = text(&status, "version");
    if version.is_empty() {
        return Err(Fault::setup("No Cryptgeon Here", format!("{} did not answer like a Cryptgeon server. Check the address in the settings.", share::host(server))));
    }
    if !version.starts_with("2.") {
        return Err(Fault::setup("Version Not Supported", format!("This server runs Cryptgeon {}. Tezbar writes notes in the format of version 2.", ui::clean_line(version, 40))));
    }
    Ok(status)
}

/// Encrypts and sends a note once, and gives back its link.
async fn create(server: &str, content: Content, limit: Limit, status: &Value) -> Result<String, Fault> {
    let most = status["max_size"].as_u64().unwrap_or(LARGEST).min(LARGEST);
    let key = kit::random::<32>()?;
    let (sealed, kind) = kit::blocking(move || contents(&key, content, most)).await?;
    if u64::try_from(sealed.len()).unwrap_or(u64::MAX) > most {
        return Err(Fault::titled("Too Large", format!("Encrypted, this has {}. The server takes at most {}.", size(u64::try_from(sealed.len()).unwrap_or(u64::MAX)), size(most))));
    }
    let mut note = Map::new();
    note.insert("contents".into(), sealed.into());
    note.insert("meta".into(), json!({"type": kind}).to_string().into());
    match limit {
        Limit::Views(n) => note.insert("views".into(), n.into()),
        Limit::Minutes(n) => note.insert("expiration".into(), n.into()),
    };
    let request = web::Request::post(format!("{server}/api/notes/"), Value::Object(note)).allow_http().limit(64 * 1024).timeout(120);
    let reply = request.send().await.map_err(|reason| share::unsent(reason.trim_end_matches('.')))?;
    if reply.status == 413 {
        return Err(Fault::titled("Too Large", "The server does not take a note of this size"));
    }
    let id = share::id(&kit::judge(reply, &share::host(server))?, "id")?;
    Ok(format!("{server}/note/{id}#{}", hex(&key)))
}

fn server(call: Call) -> Result<String, Fault> {
    kit::server(call.preferences(), "server", "server address", PUBLIC)
}

struct Note;

impl Note {
    async fn submit(call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        let status = screen["status"].clone();
        let mut errors = vec![];
        let (content, what) = if screen["type"] == "file" {
            let files: Vec<PathBuf> = array(&call.payload["formValues"]["files"]).iter().filter_map(Value::as_str).map(PathBuf::from).collect();
            if files.is_empty() {
                errors.push(("files", "Choose at least one file".to_owned()));
            }
            let what = kit::count(files.len(), "file");
            (Content::Files(files), what)
        } else {
            let content = call.field("content").to_owned();
            if content.is_empty() {
                errors.push(("content", "Enter the text of the note".to_owned()));
            }
            (Content::Text(content), "The text".into())
        };
        let (name, limit) = if screen["limit"] == "expiration" {
            ("expiration", expiration(call.field("expiration"), kit::now(), &status))
        } else {
            ("views", views(call.field("views"), &status))
        };
        let limit = match limit {
            Ok(limit) if errors.is_empty() => limit,
            result => {
                errors.extend(result.err().map(|reason| (name, reason)));
                return Err(kit::invalid(call, screen, &["views", "expiration", "files"], &errors));
            }
        };
        let server = server(call)?;
        if !share::asked(call, &server, &what, &limit.words()).await? {
            return Ok(After::Stay);
        }
        let link = create(&server, content, limit, &status).await?;
        share::done(call, screen, link, &limit.words()).await
    }
}

impl App for Note {
    fn home(&self, _: Call) -> Value {
        // The end is one hour from now unless something else is entered.
        let end = Local::now().checked_add_signed(chrono::Duration::hours(1)).map(|t| t.format("%Y-%m-%d %H:%M").to_string());
        json!({"type": "text", "limit": "views", "end": end})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if screen["at"] != "done" {
            screen["status"] = status(&server(call)?).await?;
        }
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        if screen["at"] == "done" {
            return share::done_page(screen, view);
        }
        let status = &screen["status"];
        let submit = view.submit("Create Note", "submit", Value::Null);
        let again = kit::refresh(view);
        let mut fields = vec![];
        let advanced = status["allow_advanced"] != false;
        if status["allow_files"] != false {
            let pick = view.callback("type", Value::Null);
            fields.push(field("Dropdown", "type", "Type", screen, json!(text(screen, "type")), json!({"actionId": pick, "options": [["text", "Text"], ["file", "File"]]})));
        }
        if screen["type"] == "file" {
            fields.push(field("FilePicker", "files", "Files", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseDirectories": false})));
        } else {
            fields.push(field("TextArea", "content", "Content", screen, json!(""), json!({"placeholder": "Only this computer sees it unencrypted"})));
        }
        if advanced {
            let pick = view.callback("limit", Value::Null);
            fields.push(ui::node("Form.Separator", json!({}), vec![]));
            fields.push(field("Dropdown", "limit", "Limit By", screen, json!(text(screen, "limit")), json!({"actionId": pick, "options": [["views", "Views"], ["expiration", "Time"]]})));
        }
        if screen["limit"] == "expiration" {
            fields.push(field("DatePicker", "expiration", "Expiration", screen, screen["end"].clone(), json!({"placeholder": "2030-12-31 18:00"})));
        } else if advanced {
            fields.push(field("TextField", "views", "Views", screen, json!("1"), json!({"placeholder": "How often it can be opened"})));
        }
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        let host = server(call).map(|server| share::host(&server)).unwrap_or_default();
        fields.push(describe("Server", &format!("{host}, version {}", ui::clean_line(text(status, "version"), 40))));
        let number = |name: &str| status[name].as_u64().unwrap_or_default();
        let limits = if advanced {
            format!("Views: {}. Time: {}. Size: {}.", number("max_views"), period(number("max_expiration")), size(number("max_size")))
        } else {
            format!("Every note can be opened once. Size: {}.", size(number("max_size")))
        };
        fields.push(describe("Limits", &limits));
        Page::new("Create Note", form(fields, vec![submit, again]))
    }

    async fn act(&self, call: Call<'_>, verb: &str, _: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "type" | "limit" => {
                let allowed = if verb == "type" { ["text", "file"] } else { ["views", "expiration"] };
                if let Some(choice) = allowed.iter().find(|choice| **choice == call.field("value")) {
                    screen[verb] = json!(choice);
                    screen["errors"] = Value::Null;
                }
                Ok(After::Redraw)
            }
            "submit" => Self::submit(call, screen).await,
            "copy-link" => share::copy_again(call).await,
            "again" => {
                share::forget(call.session());
                *screen = self.home(call);
                Ok(After::Reload)
            }
            _ => Ok(After::Stay),
        }
    }
}

async fn send_text(call: Call<'_>) -> Result<bool, Fault> {
    let content = text(&call.payload["argumentValues"], "text");
    if content.is_empty() {
        return Err("Type the text behind the command".into());
    }
    let server = server(call)?;
    let status = status(&server).await?;
    if !share::asked(call, &server, "The text", &Limit::Views(1).words()).await? {
        return Ok(false);
    }
    let link = create(&server, Content::Text(content.to_owned()), Limit::Views(1), &status).await?;
    kit::copy(call.ctx, &link).await.map_err(|_| Fault::titled("Link Not Copied", "The note was created, but Tezbar could not write its link to the clipboard. Nobody can open it; try again."))?;
    Ok(true)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        share::forget(text(payload, "sessionId"));
        return Ok(sdk::unchanged());
    }
    if command != "send-encrypted-text" {
        return kit::serve(&Note, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let sent = send_text(Call { ctx, payload }).await?;
    Ok(sdk::no_view(if sent { "Note created. Link copied" } else { "Nothing was sent" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a note the way the web page of Cryptgeon does.
    fn unseal(key: &[u8; 32], sealed: &str) -> Vec<u8> {
        let parts: Vec<Vec<u8>> = sealed.split("--").map(|part| STANDARD.decode(part).unwrap()).collect();
        let [mode, nonce, data] = parts.as_slice() else { panic!("three parts") };
        assert_eq!((mode.as_slice(), nonce.len()), (b"AES-GCM".as_slice(), 12));
        Aes256Gcm::new(key.into()).decrypt(Nonce::from_slice(nonce), data.as_slice()).unwrap()
    }

    /// A note has a random nonce, so published values can only be checked in the reading direction.
    #[test]
    fn a_known_note_is_opened() {
        // NIST GCM test case 14: key and nonce of zeros, one block of zeros.
        let sealed = format!("QUVTLUdDTQ==--{}--{}", STANDARD.encode([0u8; 12]), STANDARD.encode([
            0xce, 0xa7, 0x40, 0x3d, 0x4d, 0x60, 0x6b, 0x6e, 0x07, 0x4e, 0xc5, 0xd3, 0xba, 0xf3, 0x9d, 0x18, 0xd0, 0xd1, 0xc8, 0xa7, 0x99, 0x99, 0x6b, 0xf0, 0x26, 0x5b, 0x98, 0xb5, 0xd4, 0x8a, 0xb9, 0x19u8,
        ]));
        assert_eq!(unseal(&[0; 32], &sealed), [0u8; 16]);
    }

    #[test]
    fn notes_open_again() {
        let key = kit::random::<32>().unwrap();
        let (sealed, kind) = contents(&key, Content::Text("Привет 🙂\n\"x\"".into()), 1000).unwrap();
        assert!(sealed.starts_with("QUVTLUdDTQ==--") && kind == "text");
        assert_eq!(unseal(&key, &sealed), "Привет 🙂\n\"x\"".as_bytes());
        assert_ne!(sealed, contents(&key, Content::Text("Привет 🙂\n\"x\"".into()), 1000).unwrap().0);
        assert_eq!(hex(&[0, 15, 255]), "000fff");
    }

    #[test]
    fn files_keep_their_name_and_type() {
        let folder = tempfile::tempdir().unwrap();
        let (a, b) = (folder.path().join("Отчёт.v2.PDF"), folder.path().join("noextension"));
        std::fs::write(&a, b"%PDF").unwrap();
        std::fs::write(&b, b"").unwrap();
        let key = [7; 32];
        let (sealed, kind) = contents(&key, Content::Files(vec![a.clone(), b]), 1000).unwrap();
        let files: Value = serde_json::from_str(&sealed).unwrap();
        assert_eq!((kind, &files[0]["name"], &files[0]["type"], &files[0]["size"]), ("file", &json!("Отчёт.v2.PDF"), &json!("application/pdf"), &json!(4)));
        assert_eq!(unseal(&key, files[0]["contents"].as_str().unwrap()), b"%PDF");
        assert_eq!((&files[1]["type"], unseal(&key, files[1]["contents"].as_str().unwrap()).len()), (&json!("application/octet-stream"), 0));
        assert!(contents(&key, Content::Files(vec![a]), 4).unwrap_err().contains("4 B"));
        assert!(contents(&key, Content::Files(vec![folder.path().into()]), 1000).unwrap_err().contains("folder"));
        assert!(contents(&key, Content::Files(vec![folder.path().join("gone")]), 1000).is_err());
    }

    #[test]
    fn limits_follow_the_server() {
        let status = json!({"max_views": 100, "max_expiration": 360});
        assert_eq!(views(" 100 ", &status), Ok(Limit::Views(100)));
        for bad in ["0", "101", "", "-1", "1.5", "x", "99999999999999999999999"] {
            assert!(views(bad, &status).is_err(), "{bad}");
        }
        let now = moment("2030-01-01 12:00").unwrap().timestamp_millis();
        assert_eq!(expiration("2030-01-01 12:30", now, &status), Ok(Limit::Minutes(30)));
        assert_eq!(expiration("2030-01-01T18:00", now - 1, &status), Err("This server keeps notes for at most 6 hours".into()));
        assert_eq!(expiration("2030-01-01T12:01:30", now, &status), Ok(Limit::Minutes(2)));
        for bad in ["", "2030-01-01", "2030-01-01 12:00", "tomorrow", "2030-13-01 12:00"] {
            assert!(expiration(bad, now, &status).is_err(), "{bad}");
        }
        assert_eq!([period(360), period(1), period(1470), period(0)], ["6 hours", "1 minute", "1 day 30 minutes", "0 minutes"]);
        assert_eq!([size(999), size(52_428_800)], ["999 B", "52 MB"]);
    }
}
