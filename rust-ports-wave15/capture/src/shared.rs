//! What the extensions of this lane have in common: requests with readable failures, the
//! screens for a missing key, a failure and a finished form, and small form helpers.
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{Reply, Request};
use url::Url;

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const REFRESH: &str = "extension:refresh-session";
pub const DISPOSE: &str = "extension:dispose-session";
const NO_ANSWER: &str = "Could not reach the service";

// ---------------------------------------------------------------- values

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn pref(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

pub fn flag(payload: &Value, name: &str, default: bool) -> bool {
    payload["preferences"][name].as_bool().unwrap_or(default)
}

/// What was typed into a form field, without spaces around it.
pub fn typed(payload: &Value, name: &str) -> String {
    ui::text(&payload["formValues"], name).trim().to_owned()
}

/// The new value of a dropdown or field that reports every change.
pub fn changed(payload: &Value) -> &str {
    ui::text(&payload["formValues"], "value")
}

/// The picks of a tag picker. A single pick can arrive as plain text.
pub fn picked(payload: &Value, name: &str) -> Vec<String> {
    match &payload["formValues"][name] {
        Value::Array(values) => values.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        Value::String(text) if !text.trim().is_empty() => {
            text.split(',').map(|part| part.trim().to_owned()).filter(|part| !part.is_empty()).collect()
        }
        _ => vec![],
    }
}

/// A string or number as text. Services are not consistent about the type of their ids.
pub fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// At most `count` characters, with an ellipsis when something was cut.
pub fn shorten(text: &str, count: usize) -> String {
    let text = ui::clean_line(text, 8000);
    if text.chars().count() <= count {
        return text;
    }
    format!("{}…", text.chars().take(count).collect::<String>().trim_end())
}

pub fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen: Vec<String> = vec![];
    for value in values {
        if !value.is_empty() && !seen.contains(&value) {
            seen.push(value);
        }
    }
    seen
}

pub fn instant(raw: &str) -> Option<DateTime<Utc>> {
    Some(DateTime::parse_from_rfc3339(raw.trim()).ok()?.with_timezone(&Utc))
}

/// Text out of a piece of HTML: tags dropped, line breaks kept, common entities decoded.
pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tag = &rest[open..];
        let name: String =
            tag[1..].trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        if name.is_empty() && !tag.starts_with("<!") {
            out.push('<');
            rest = &tag[1..];
            continue;
        }
        let skipped = match name.as_str() {
            "style" | "script" | "head" | "title" if !tag.starts_with("</") => after_closing(tag, &name),
            _ if tag.starts_with("<!--") => tag.find("-->").map(|end| end + 3),
            _ => tag.find('>').map(|end| end + 1),
        };
        if matches!(name.as_str(), "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "table") {
            out.push('\n');
        } else if matches!(name.as_str(), "td" | "th") {
            out.push(' ');
        }
        rest = skipped.map_or("", |end| &tag[end..]);
    }
    out.push_str(rest);
    let lines: Vec<String> = entities(&out).lines().map(|line| ui::clean_line(line, 20_000)).collect();
    let mut text = lines.join("\n");
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    text.trim().to_owned()
}

/// The end of `</name>` in a text that starts with `<name …>`.
fn after_closing(tag: &str, name: &str) -> Option<usize> {
    // ASCII lower case keeps every byte position.
    let lower = tag.to_ascii_lowercase();
    let close = lower.find(&format!("</{name}"))?;
    Some(close + lower[close..].find('>')? + 1)
}

fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        let end = tail.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((entity(&tail[..end])?, end))) {
            Some((character, end)) => {
                out.push(character);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "zwnj" | "zwj" | "shy" => '\u{200b}',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// Where files go when no other folder is chosen.
pub fn downloads() -> Result<std::path::PathBuf, String> {
    #[cfg(feature = "fixture-network")]
    if let Some(folder) = std::env::var_os("TEZBAR_PORT_DOWNLOADS") {
        return Ok(folder.into());
    }
    dirs::download_dir().ok_or_else(|| "The Downloads folder was not found".into())
}

/// Writes a new file and never replaces one: `name.ext`, then `name-2.ext` and so on.
pub async fn save_new(folder: std::path::PathBuf, name: String, extension: &str, bytes: Vec<u8>) -> Result<String, String> {
    let extension = extension.to_owned();
    let write = move || {
        let failed = |error: std::io::Error| match error.kind() {
            std::io::ErrorKind::PermissionDenied => format!("Tezbar may not write to {}", folder.display()),
            _ => format!("Could not save the file in {}", folder.display()),
        };
        std::fs::create_dir_all(&folder).map_err(failed)?;
        for number in 1..1000 {
            let tail = if number == 1 { String::new() } else { format!("-{number}") };
            let path = folder.join(format!("{name}{tail}.{extension}"));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let written = std::io::Write::write_all(&mut file, &bytes).and_then(|()| file.sync_all());
                    if let Err(error) = written {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(failed(error));
                    }
                    return Ok(path.to_string_lossy().into_owned());
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(failed(error)),
            }
        }
        Err("There are too many files with this name in the folder".into())
    };
    tokio::task::spawn_blocking(write).await.map_err(|_| "Saving the file was interrupted")?
}

/// A file name part made of plain letters and digits.
pub fn slug(text: &str, fallback: &str) -> String {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let name: String = words.join("-").chars().take(40).collect();
    let name = name.trim_matches('-');
    if name.is_empty() { fallback.to_owned() } else { name.to_owned() }
}

// ---------------------------------------------------------------- requests

#[derive(Debug)]
pub struct Failure {
    pub text: String,
    /// 0 when there was no HTTP answer.
    pub status: u16,
    /// The change may have been made even though no clear answer came back.
    pub unsure: bool,
    /// The JSON of an error answer, for services with their own error codes.
    pub body: Value,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self { text, status: 0, unsure: false, body: Value::Null }
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.text
    }
}

impl Failure {
    /// The reason, with a warning when repeating the action could do it twice.
    pub fn notice(&self) -> String {
        if self.unsure {
            format!("{} It may have gone through all the same, so check before you try again.", self.text)
        } else {
            self.text.clone()
        }
    }
}

/// Sends a request and turns every other than 2xx answer into something a person can act on.
pub async fn call(request: Request, service: &str, secrets: &[&str]) -> Result<Reply, Failure> {
    let write = request.method != Method::GET;
    let target = request.url.clone();
    match request.send().await {
        Ok(reply) if reply.ok() => Ok(reply),
        Ok(reply) => Err(Failure {
            text: explain(&reply, service, secrets),
            unsure: write && matches!(reply.status, 502 | 504),
            status: reply.status,
            body: reply.json().unwrap_or_default(),
        }),
        Err(text) => {
            // A refused connection means nothing was sent. If the server does accept
            // connections, the request may have arrived before the line broke.
            let unsure = write
                && if text.starts_with(NO_ANSWER) {
                    listens(&target).await
                } else {
                    ["took too long", "dropped", "too large"].iter().any(|part| text.contains(part))
                };
            Err(Failure { unsure, ..text.replace("the service", service).replace("The service", service).into() })
        }
    }
}

/// The JSON of an answer. An answer without a body is `null`.
pub async fn fetch(request: Request, service: &str, secrets: &[&str]) -> Result<Value, Failure> {
    let write = request.method != Method::GET;
    let reply = call(request, service, secrets).await?;
    if reply.body.is_empty() {
        return Ok(Value::Null);
    }
    reply.json().map_err(|_| Failure {
        unsure: write,
        ..format!("{service} sent an answer that could not be read. Try again later.").into()
    })
}

async fn listens(address: &str) -> bool {
    #[cfg(feature = "fixture-network")]
    let fixture = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").ok();
    #[cfg(feature = "fixture-network")]
    let address = fixture.as_deref().unwrap_or(address);
    let Ok(url) = Url::parse(address) else { return false };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    let host = host.trim_matches(['[', ']']).to_owned();
    let connection = tokio::net::TcpStream::connect((host, port));
    matches!(tokio::time::timeout(Duration::from_secs(2), connection).await, Ok(Ok(_)))
}

fn explain(reply: &Reply, service: &str, secrets: &[&str]) -> String {
    let text = match reply.status {
        401 => return format!("{service} did not accept your key. Check it in the extension settings."),
        403 => format!("{service} refused this request (HTTP 403)."),
        404 => format!("{service} could not find this."),
        429 => match reply.header("retry-after").and_then(|s| s.trim().parse::<u32>().ok()) {
            Some(seconds) => return format!("{service} is limiting requests. Try again in {seconds} s."),
            None => return format!("{service} is limiting requests. Try again in a moment."),
        },
        500..=599 => format!("{service} is having problems (HTTP {}). Try again later.", reply.status),
        status => format!("{service} did not accept the request (HTTP {status})."),
    };
    match reply.json().ok().and_then(|body| reason(&body, secrets)) {
        Some(reason) => format!("{text} It said: {reason}"),
        None => text,
    }
}

/// The reason inside an error body, on one short line and without the user's secrets.
pub fn reason(body: &Value, secrets: &[&str]) -> Option<String> {
    let mut line = ui::clean_line(&find_reason(body, 0)?, 2000);
    for secret in secrets.iter().filter(|secret| secret.len() > 3) {
        line = line.replace(secret, "[hidden]");
    }
    let line = shorten(&line, 200);
    (!line.is_empty()).then_some(line)
}

fn find_reason(value: &Value, depth: u8) -> Option<String> {
    if depth > 5 {
        return None;
    }
    match value {
        Value::String(text) => Some(text.clone()).filter(|text| !text.trim().is_empty()),
        Value::Array(values) => values.iter().find_map(|value| find_reason(value, depth + 1)),
        Value::Object(map) => ["message", "detail", "error", "errors", "resolution", "msg", "title"]
            .iter()
            .filter_map(|key| map.get(*key))
            .find_map(|value| find_reason(value, depth + 1)),
        _ => None,
    }
}

// ---------------------------------------------------------------- screens

/// Shown when a key is missing: what to set, where to get it, and the way there.
pub fn setup(state: &mut Value, title: &str, text: &str, key_page: Option<&str>) -> Value {
    let mut view = View::default();
    view.action("Open Settings", "settings", Value::Null);
    if let Some(page) = key_page {
        view.action("Open Setup Page", "open", page);
    }
    view.action("Check Again", "refresh", Value::Null);
    let root = node("Detail", json!({"markdown": format!("# {title}\n\n{text}")}), vec![]);
    view.finish(state, title, root)
}

/// Shown when something could not be read. Refresh repeats the attempt. With `back` the screen
/// also offers the way to the list it came from.
pub fn failed(state: &mut Value, title: &str, text: &str, back: bool) -> Value {
    let mut view = View::default();
    view.action("Refresh", "refresh", Value::Null);
    if back {
        view.action("Back", "back", Value::Null);
    }
    view.action("Open Settings", "settings", Value::Null);
    let markdown = format!("# This did not work\n\n{}\n\nPress Refresh to try again.", ui::escape_markdown(text));
    let mut root = node("Detail", json!({"markdown": markdown}), vec![]);
    if back {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, title, root)
}

/// Shown after a form was sent. The next form has to be a new screen: the app keeps typed text
/// for as long as the same form stays open. `actions` are (title, verb, data).
pub fn done(state: &mut Value, title: &str, markdown: &str, actions: &[(&str, &str, Value)]) -> Value {
    let mut view = View::default();
    for (label, verb, data) in actions {
        view.action(label, verb, data.clone());
    }
    let root = node("Detail", json!({"markdown": markdown}), vec![]);
    with_toast(view.finish(state, title, root), true, title)
}

pub fn with_toast(mut reply: Value, success: bool, title: &str) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": title, "message": ""}]);
    reply
}

/// The verbs every extension has: open a link, copy text, open the settings.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "settings" => {
            let opened = ctx.host("host.settings.open", json!({"section": "extensions"})).await;
            opened.map(|_| sdk::unchanged())
        }
        _ => return None,
    })
}

/// True only when the user pressed `button`.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": title, "message": message, "type": "warning",
        "buttons": ["Cancel", button], "cancelId": 0, "defaultId": 0,
        "primaryAction": {"title": button, "style": "destructive"},
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"] == 1 || reply == true || reply["confirmed"] == true)
}

pub fn shortcut(view: &mut View, id: &str, key: &str, modifiers: &[&str]) {
    if let Some(action) = view.actions.iter_mut().find(|action| action["id"] == id) {
        action["shortcut"] = json!({"key": key, "modifiers": modifiers});
    }
}

pub fn destructive(view: &mut View, id: &str) {
    if let Some(action) = view.actions.iter_mut().find(|action| action["id"] == id) {
        action["style"] = json!("destructive");
    }
}

pub fn label(title: &str, text: &str) -> Option<Value> {
    (!text.is_empty()).then(|| node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]))
}

pub fn detail(markdown: String, rows: Vec<Value>) -> Value {
    let mut root = node("Detail", json!({"markdown": markdown}), vec![]);
    if !rows.is_empty() {
        root["metadata"] = node("Detail.Metadata", json!({}), rows);
    }
    root
}

// ---------------------------------------------------------------- forms

pub fn input(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

/// The app does not send a form while a required field is empty.
pub fn required(mut field: Value) -> Value {
    field["props"]["required"] = json!(true);
    field
}

pub fn info(mut field: Value, text: &str) -> Value {
    field["props"]["info"] = json!(text);
    field
}

pub fn note(text: &str) -> Value {
    node("Form.Description", json!({"text": text}), vec![])
}

pub fn checkbox(id: &str, label: &str, value: bool) -> Value {
    node("Form.Checkbox", json!({"id": id, "label": label, "defaultValue": value}), vec![])
}

/// A dropdown field. With `action` the extension controls the value and hears of every change.
pub fn choice(id: &str, title: &str, value: &str, action: Option<&str>, options: &[(String, String)]) -> Value {
    let mut props = json!({"id": id, "title": title});
    match action {
        Some(action) => {
            props["value"] = json!(value);
            props["actionId"] = json!(action);
        }
        None => props["defaultValue"] = json!(value),
    }
    let items = options
        .iter()
        .map(|(value, title)| node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    node("Form.Dropdown", props, items)
}

/// The app shows the values of a tag picker as they are, so options are plain names.
pub fn tags(id: &str, title: &str, chosen: &[String], options: &[String]) -> Value {
    let items = options
        .iter()
        .map(|name| node("Form.TagPicker.Item", json!({"value": name, "title": name}), vec![]))
        .collect();
    node("Form.TagPicker", json!({"id": id, "title": title, "defaultValue": chosen}), items)
}

pub fn options<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    pairs.into_iter().map(|(value, title)| (value.to_owned(), title.to_owned())).collect()
}

/// A key as it can be sent in a header, or a sentence that says what is wrong with it.
pub fn key(payload: &Value, name: &str, label: &str) -> Result<String, String> {
    let value = pref(payload, name);
    if value.is_empty() {
        return Err(format!("Add your {label} in the extension settings."));
    }
    if value.len() > 4096 || !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(format!(
            "The {label} contains spaces or characters that cannot be part of it. Paste it again in the extension settings."
        ));
    }
    Ok(value)
}

/// The text on the clipboard, or nothing when it cannot be read.
pub async fn clipboard(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(shorten("Встреча с командой", 7), "Встреча…");
        assert_eq!(shorten("🎉🎉🎉", 2), "🎉🎉…");
        assert_eq!(shorten("", 5), "");
        assert_eq!(shorten(&"д".repeat(10_000), 3), "ддд…");
    }

    #[test]
    fn file_names_are_plain() {
        assert_eq!(slug("API: Design / Review!", "x"), "api-design-review");
        assert_eq!(slug("..\\/:*?", "meeting"), "meeting");
        assert_eq!(slug(&"Встреча ".repeat(50), "x").chars().count(), 40 - 1);
    }

    #[test]
    fn html_becomes_readable_text() {
        let html = "<html><head><title>x</title><style>p{a:1}</style></head><body><p>Код:&nbsp;<b>12&amp;3</b></p>\
                    <!-- a > b --><div>&#128512; 1 < 2</div><script>var a='<p>';</script>end";
        assert_eq!(strip_html(html), "Код: 12&3\n\n😀 1 < 2\nend");
        assert_eq!(strip_html(""), "");
        assert_eq!(strip_html("a <b"), "a");
        assert_eq!(strip_html("&unknown; & 100% &#xZZ;"), "&unknown; & 100% &#xZZ;");
        assert_eq!(strip_html("<style>never closed 🎉"), "");
        assert_eq!(strip_html(&"<p>д</p>".repeat(3)), "д\n\nд\n\nд");
    }

    #[test]
    fn reasons_are_found_and_carry_no_secret() {
        let body = json!({"error": {"errors": [{"message": "bad key abc123\nretry"}]}});
        assert_eq!(reason(&body, &["abc123"]).as_deref(), Some("bad key [hidden] retry"));
        assert_eq!(reason(&json!({"error": ""}), &[]), None);
        assert_eq!(reason(&json!([1, 2]), &[]), None);
    }

    #[test]
    fn keys_with_odd_characters_are_explained() {
        let given = |key_text: &str| key(&json!({"preferences": {"apiKey": key_text}}), "apiKey", "API key");
        assert_eq!(given(" abc "), Ok("abc".into()));
        assert!(given("").unwrap_err().contains("Add your API key"));
        assert!(given("ключ").unwrap_err().contains("Paste it again"));
        assert!(given("a b").is_err());
    }

    #[test]
    fn picks_arrive_as_a_list_or_as_text() {
        let given = |value: Value| picked(&json!({"formValues": {"tags": value}}), "tags");
        assert_eq!(given(json!(["a", "b"])), ["a", "b"]);
        assert_eq!(given(json!("a, b,")), ["a", "b"]);
        assert!(given(Value::Null).is_empty());
    }
}
