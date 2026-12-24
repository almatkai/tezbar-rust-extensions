//! What the extensions of this lane have in common: readable failures, small screens,
//! form fields and safe text.
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{Reply, Request};
use url::{Position, Url};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const DISPOSE: &str = "extension:dispose-session";

// ---------------------------------------------------------------- requests

#[derive(Debug)]
pub struct Failure {
    pub text: String,
    /// 0 when there was no HTTP answer.
    pub status: u16,
    /// The change may have been made even though no clear answer came back.
    pub unsure: bool,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self { text, status: 0, unsure: false }
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// The notice shown over a form or list that stays open.
impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        if failure.unsure {
            format!("{} It may still have been saved, so check before trying again.", failure.text)
        } else {
            failure.text
        }
    }
}

/// Sends a request and turns every non-2xx answer into something a person can act on.
/// `secrets` never appear in the text, even if the server repeats them.
pub async fn call(request: Request, service: &str, secrets: &[&str]) -> Result<Reply, Failure> {
    let write = request.method != Method::GET;
    match request.send().await {
        Ok(reply) if reply.ok() => Ok(reply),
        Ok(reply) => Err(Failure {
            text: explain(&reply, service, secrets),
            status: reply.status,
            unsure: write && matches!(reply.status, 502 | 504 | 524),
        }),
        Err(text) => Err(Failure {
            unsure: write && ["took too long", "dropped", "too large"].iter().any(|part| text.contains(part)),
            text: text.replace("The service", service).replace("the service", service),
            status: 0,
        }),
    }
}

pub async fn json(request: Request, service: &str, secrets: &[&str]) -> Result<Value, Failure> {
    let unsure = request.method != Method::GET;
    let reply = call(request, service, secrets).await?;
    let text = format!("{service} sent an answer that could not be read. Try again later.");
    reply.json().map_err(|_| Failure { text, status: reply.status, unsure })
}

fn explain(reply: &Reply, service: &str, secrets: &[&str]) -> String {
    let text = match reply.status {
        300..=399 => return format!("{service} redirected the request. Check the address in the extension settings."),
        401 => return format!("{service} did not accept your key. Check it in the extension settings."),
        403 => format!("{service} refused this request."),
        404 => format!("{service} could not find this. It may have been deleted."),
        429 => match reply.header("retry-after").and_then(|s| s.trim().parse::<u32>().ok()) {
            Some(seconds) => return format!("{service} is limiting requests. Try again in {seconds} s."),
            None => return format!("{service} is limiting requests. Try again in a moment."),
        },
        500..=599 => format!("{service} is having problems (HTTP {}). Try again later.", reply.status),
        status => format!("{service} did not accept the request (HTTP {status})."),
    };
    match server_message(reply, secrets) {
        Some(reason) => format!("{text} The server said: {reason}"),
        None => text,
    }
}

fn server_message(reply: &Reply, secrets: &[&str]) -> Option<String> {
    let raw = match reply.json() {
        Ok(value) => find_message(&value, 0)?,
        Err(_) => reply.text(),
    };
    let mut line = ui::clean_line(&raw, 2000);
    if line.starts_with('<') {
        return None;
    }
    for secret in secrets.iter().filter(|s| s.len() > 3) {
        line = line.replace(secret, "***");
    }
    let line = clip(&line, 200);
    (!line.is_empty()).then_some(line)
}

fn find_message(value: &Value, depth: u8) -> Option<String> {
    match value {
        _ if depth > 5 => None,
        Value::String(text) => Some(text.clone()).filter(|t| !t.trim().is_empty()),
        Value::Array(list) => list.iter().find_map(|v| find_message(v, depth + 1)),
        Value::Object(map) => ["message", "error_description", "detail", "error", "errors", "hint"]
            .iter()
            .filter_map(|key| map.get(*key))
            .find_map(|v| find_message(v, depth + 1)),
        _ => None,
    }
}

pub fn pref(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

/// A key from the settings, or a sentence that says what is missing.
pub fn credential(payload: &Value, key: &str, label: &str) -> Result<String, String> {
    let value = pref(payload, key);
    if value.is_empty() {
        return Err(format!("Add your {label} in the extension settings."));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(format!("The {label} has spaces or letters that cannot be part of it. Paste it again in the extension settings."));
    }
    Ok(value)
}

/// Checks a server address the user typed and drops trailing slashes. Sub-paths stay.
pub fn base_address(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or("The server address must start with http:// or https://. Check it in the extension settings.")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Remove the user name and password from the server address in the extension settings.".into());
    }
    Ok(url[..Position::AfterPath].trim_end_matches('/').to_owned())
}

/// Ids that go into app links and request paths.
pub fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// A string or number as text. Services are not consistent about the type of their ids.
pub fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The rows of `value[key]`, or nothing if it is not a list.
pub fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

/// 16 random bytes as a version 4 UUID.
pub fn uuid() -> Result<String, String> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

// ---------------------------------------------------------------- screens

pub fn list(props: Value, children: Vec<Value>) -> Value {
    node("List", props, children)
}

/// Something is missing in the settings: what it is, and the way there.
pub fn setup(state: &mut Value, title: &str, text: &str, key_page: &str) -> Value {
    let mut view = View::default();
    let mut ids = vec![view.action("Open Settings", "settings", Value::Null)];
    if !key_page.is_empty() {
        ids.push(view.action("Get a Key", "open", key_page));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let root = list(json!({}), vec![ui::empty("List.EmptyView", &format!("Set up {title}"), text, &ids)]);
    view.finish(state, title, root)
}

/// A failed screen: what happened, Refresh, Open Settings and, inside a command, Back.
pub fn failed(state: &mut Value, title: &str, text: &str, back: bool) -> Value {
    let mut view = View::default();
    let ids = [view.action("Refresh", "refresh", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let mut root = list(json!({}), vec![ui::empty("List.EmptyView", "This did not work", text, &ids)]);
    if back {
        go_back(&mut view, &mut root);
    }
    view.finish(state, title, root)
}

/// The same for a list that the service searches: the field stays, so a failed search can be corrected.
pub fn failed_search(state: &mut Value, title: &str, text: &str) -> Value {
    let mut reply = failed(state, title, text, false);
    let props = &mut reply["root"]["props"];
    (props["__hasServerSearch"], props["filtering"]) = (json!(true), json!(false));
    reply
}

pub fn go_back(view: &mut View, root: &mut Value) {
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
}

pub fn detail(markdown: &str, metadata: Vec<Value>) -> Value {
    let mut root = node("Detail", json!({"markdown": markdown}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = node("Detail.Metadata", json!({}), metadata);
    }
    root
}

/// A metadata row, or nothing when the value is empty. `prefix` is `Detail` or `List.Item.Detail`.
pub fn label(prefix: &str, title: &str, text: &str) -> Option<Value> {
    (!text.is_empty()).then(|| node(&format!("{prefix}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
}

pub fn tag_row(prefix: &str, title: &str, tags: &[String]) -> Option<Value> {
    (!tags.is_empty()).then(|| {
        let item = format!("{prefix}.Metadata.TagList.Item");
        let children = tags.iter().map(|t| node(&item, json!({"text": t}), vec![])).collect();
        node(&format!("{prefix}.Metadata.TagList"), json!({"title": title}), children)
    })
}

/// Adds the side pane of a list row.
pub fn pane(row: &mut Value, markdown: &str, metadata: Vec<Value>) {
    let mut pane = node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !metadata.is_empty() {
        pane["metadata"] = node("List.Item.Detail.Metadata", json!({}), metadata);
    }
    row["children"] = json!([pane]);
}

pub fn destructive(view: &mut View, id: &str) {
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
        action["style"] = json!("destructive");
    }
}

pub fn with_toast(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title, "message": ""}]);
    reply
}

// ---------------------------------------------------------------- host

/// Actions every screen shares.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .map(|_| sdk::unchanged())
            .map_err(|_| "Tezbar could not open the settings".to_owned()),
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        _ => return None,
    })
}

/// Opens a link of an installed app. `target` must be built from checked ids only.
pub async fn open_app(ctx: &ExtensionContext, target: &str, app: &str) -> CoreResult {
    match sdk::open(ctx, target).await.and_then(|reply| ui::checked(reply, "")) {
        Ok(_) => Ok(sdk::unchanged()),
        Err(_) => Err(format!("Could not open {app}. Is it installed?")),
    }
}

/// True only when the user pressed `button`.
pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> bool {
    ctx.host(
        "host.dialog.confirm",
        json!({
            "title": title, "message": title, "detail": detail, "type": "warning",
            "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0,
        }),
    )
    .await
    .is_ok_and(|reply| reply["response"] == 1)
}

pub async fn clipboard(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

// ---------------------------------------------------------------- forms

/// A text field. `kind` is TextField, TextArea, PasswordField or DatePicker.
pub fn input(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    let mut props = json!({"id": id, "title": title, "placeholder": placeholder});
    if !value.is_empty() {
        props["defaultValue"] = json!(value);
    }
    node(&format!("Form.{kind}"), props, vec![])
}

/// The app does not send a form while a required field is empty.
pub fn required(mut field: Value) -> Value {
    field["props"]["required"] = json!(true);
    field
}

pub fn choice<'a>(id: &str, title: &str, value: &str, options: impl IntoIterator<Item = (&'a str, &'a str)>) -> Value {
    let children = options
        .into_iter()
        .map(|(value, title)| node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), children)
}

pub fn note(title: &str, text: &str) -> Value {
    node("Form.Description", json!({"title": title, "text": text}), vec![])
}

pub fn typed(payload: &Value, id: &str) -> String {
    ui::text(&payload["formValues"], id).trim().to_owned()
}

/// A typed date with or without a time, in the user's zone.
pub fn typed_moment(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&Local));
    }
    let at = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())
        .or_else(|| Some(NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_time(NaiveTime::MIN)))?;
    // An hour skipped by the clock change moves forward.
    Local
        .from_local_datetime(&at)
        .earliest()
        .or_else(|| Local.from_local_datetime(&at.checked_add_signed(chrono::Duration::hours(1))?).earliest())
}

// ---------------------------------------------------------------- text

/// A timestamp in milliseconds, in seconds or as ISO text.
pub fn moment(value: &Value) -> Option<DateTime<Local>> {
    if let Some(text) = value.as_str() {
        return DateTime::parse_from_rfc3339(text).ok().map(|at| at.with_timezone(&Local));
    }
    let number = value.as_f64()? as i64;
    let millis = if number.unsigned_abs() < 100_000_000_000 { number.checked_mul(1000)? } else { number };
    Local.timestamp_millis_opt(millis).single()
}

pub fn time_text(value: &Value) -> String {
    moment(value).map(|at| at.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

pub fn day_text(value: &Value) -> String {
    moment(value).map(|at| at.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// At most `max` characters, with an ellipsis when something was cut.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// Text from outside as one line, or `fallback` when nothing is left.
pub fn line_or(text: &str, max: usize, fallback: &str) -> String {
    let line = clip(&ui::clean_line(text, max.saturating_mul(8)), max);
    if line.is_empty() { fallback.to_owned() } else { line }
}

/// Every word of `query` is somewhere in one of `texts`.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let all = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

/// The user's own Markdown, kept as Markdown but without loading remote pictures or HTML.
pub fn note_markdown(text: &str) -> String {
    let text = ui::bounded(text, 400_000);
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    for line in text.lines() {
        let start = line.trim_start();
        let fence = start.starts_with("```") || start.starts_with("~~~");
        if fence || fenced {
            fenced ^= fence;
            out.push_str(line);
        } else {
            for (index, part) in line.split('`').enumerate() {
                if index > 0 {
                    out.push('`');
                }
                if index % 2 == 0 {
                    out.push_str(&part.replace('<', "\\<").replace("![", "\\!["));
                } else {
                    out.push_str(part);
                }
            }
        }
        out.push('\n');
    }
    out
}

/// Plain text shown as it is, line by line.
pub fn preview(text: &str) -> String {
    ui::escape_markdown(&clip(text, 4000)).replace('\n', "  \n")
}

/// Text that may contain HTML, as plain text.
pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tag = &rest[open..];
        let is_tag = tag[1..].starts_with(|c: char| c.is_alphabetic() || matches!(c, '/' | '!'));
        let Some(close) = tag.find('>').filter(|_| is_tag) else {
            out.push('<');
            rest = &tag[1..];
            continue;
        };
        let name = tag[1..close].split([' ', '/']).find(|s| !s.is_empty()).unwrap_or_default().to_ascii_lowercase();
        if matches!(name.as_str(), "p" | "br" | "div" | "li") && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        rest = &tag[close + 1..];
    }
    out.push_str(rest);
    entities(&out)
}

/// `&amp;`, `&#39;` and `&#x27;` as characters. Anything unknown stays as it is.
pub fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let found = rest.char_indices().take(12).find(|(_, c)| *c == ';').and_then(|(end, _)| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                name => {
                    let code = name.strip_prefix('#')?;
                    let number = match code.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => code.parse().ok()?,
                    };
                    char::from_u32(number)?
                }
            };
            Some((c, end + 1))
        });
        let (c, length) = found.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[length..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply { status, headers: Default::default(), body: body.into() }
    }

    #[test]
    fn addresses_keep_the_sub_path_and_lose_the_slash() {
        assert_eq!(base_address(" https://a.example/v1/?x#y ").unwrap(), "https://a.example/v1");
        assert_eq!(base_address("http://10.0.0.5:3000").unwrap(), "http://10.0.0.5:3000");
        for bad in ["", "a.example", "localhost:3000", "ftp://a.example", "https://u:p@a.example"] {
            assert!(base_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn server_reasons_are_short_and_without_secrets() {
        let text = explain(&reply(400, r#"{"errors":[{"message":"Bad key sk-secret"}]}"#), "Notes", &["sk-secret"]);
        assert_eq!(text, "Notes did not accept the request (HTTP 400). The server said: Bad key ***");
        assert!(!explain(&reply(500, "<html>x</html>"), "Notes", &[]).contains("html"));
        assert!(!explain(&reply(401, "sk"), "Notes", &[]).contains("said"));
        assert!(explain(&reply(404, &"ж".repeat(5000)), "Notes", &[]).chars().count() < 400);
    }

    #[test]
    fn dates() {
        let at = typed_moment("2026-03-05 14:30").unwrap();
        assert_eq!(typed_moment(&at.to_rfc3339()), Some(at));
        assert_eq!(typed_moment(" 2026-03-05 ").unwrap().format("%Y-%m-%d %H:%M").to_string(), "2026-03-05 00:00");
        for bad in ["", "tomorrow", "2026-13-01", "🎉"] {
            assert!(typed_moment(bad).is_none(), "{bad}");
        }
        assert_eq!(moment(&json!(1_700_000_000)), moment(&json!(1_700_000_000_000_i64)));
        assert_eq!(moment(&json!("2023-11-14T22:13:20Z")), moment(&json!(1_700_000_000)));
        for bad in [json!(null), json!(1e300), json!("x"), json!(-1e300)] {
            assert_eq!(time_text(&bad), "", "{bad}");
        }
    }

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!(clip("привет", 3), "при…");
        assert_eq!(line_or("🙂\n🙂", 5, "x"), "🙂 🙂");
        assert_eq!(line_or(" \n ", 5, "Untitled"), "Untitled");
        assert!(line_or(&"ю".repeat(100_000), 80, "").chars().count() <= 81);
        assert!(matches("ПРИВ мир", &["Привет", "весь мир"]));
        assert!(!matches("нет", &["Привет"]));
    }

    #[test]
    fn notes_stay_markdown_without_pictures_or_html() {
        let shown = note_markdown("**b** ![x](https://t.example/p.png) <img src=x> `<i>`\n```\n<b>\n```\n<b>");
        assert!(shown.contains("**b** \\![x]"));
        assert!(shown.contains("\\<img src=x> `<i>`"));
        assert!(shown.contains("\n<b>\n```\n\\<b>"));
    }

    #[test]
    fn html_becomes_text() {
        assert_eq!(strip_html("<p>a &amp; b</p><p>ю</p>").trim(), "a & b\nю");
        assert_eq!(strip_html("1 < 2 & unclosed <b"), "1 < 2 & unclosed <b");
        assert_eq!(entities("&#39;&#x27;&lt;&bogus;&#99999999;& я&"), "''<&bogus;&#99999999;& я&");
        assert_eq!(entities("&ююююююююююю;"), "&ююююююююююю;");
    }

    #[test]
    fn random_ids_are_version_4() {
        let id = uuid().unwrap();
        assert_eq!((id.len(), id.as_bytes()[14]), (36, b'4'));
        assert_ne!(id, uuid().unwrap());
        assert!(plain_id(&id) && !plain_id("a/b") && !plain_id(""));
    }
}
