//! What all five note services need: readable failures, forms that keep the typed text,
//! safe markdown and the few host calls they share.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{Reply, Request};
use url::{Position, Url};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const DISPOSE: &str = "extension:dispose-session";
const DRAFTS: &str = "drafts";
const NO_ANSWER: &str = "Could not reach the service";

// ---------------------------------------------------------------- requests

#[derive(Debug)]
pub struct Failure {
    pub text: String,
    /// The change may have been made even though no clear answer came back.
    pub unsure: bool,
    /// 0 when there was no HTTP answer.
    pub status: u16,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self { text, unsure: false, status: 0 }
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Failure {
    pub fn unreachable(&self) -> bool {
        self.status == 0 && self.text.starts_with(NO_ANSWER)
    }
}

/// Sends a request and turns every non-2xx answer into something a person can act on.
pub async fn call(request: Request, service: &str, secrets: &[&str]) -> Result<Reply, Failure> {
    let write = request.method != Method::GET;
    let target = request.url.clone();
    match request.send().await {
        Ok(reply) if reply.ok() => Ok(reply),
        Ok(reply) => Err(Failure {
            text: explain(&reply, service, secrets),
            unsure: write && matches!(reply.status, 502 | 504),
            status: reply.status,
        }),
        Err(text) => {
            // A refused connection means nothing was sent. If the server does accept
            // connections, the request may have arrived before the line broke.
            let unsure = write
                && if text.starts_with(NO_ANSWER) {
                    listens(&target).await
                } else {
                    ["took too long", "dropped", "too large"].iter().any(|p| text.contains(p))
                };
            Err(Failure { text: text.replace("The service", service), unsure, status: 0 })
        }
    }
}

pub async fn json(request: Request, service: &str, secrets: &[&str]) -> Result<Value, Failure> {
    let write = request.method != Method::GET;
    let reply = call(request, service, secrets).await?;
    reply.json().map_err(|_| Failure {
        text: format!("{service} sent an answer that could not be read. Check that the server address is right."),
        unsure: write,
        status: reply.status,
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
    matches!(
        tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect((host, port))).await,
        Ok(Ok(_))
    )
}

fn explain(reply: &Reply, service: &str, secrets: &[&str]) -> String {
    let text = match reply.status {
        300..=399 => {
            return format!("{service} redirected the request. Check the server address in the settings; it may need https://.")
        }
        401 => return format!("{service} did not accept your key. Check it in the extension settings."),
        403 => format!("{service} refused this request."),
        404 => format!("{service} could not find this. It may have been deleted, or the server address may be wrong."),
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

/// The reason inside an error body, shortened and with the user's secrets blanked out.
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
    if depth > 5 {
        return None;
    }
    match value {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(inner @ (Value::Array(_) | Value::Object(_))) => find_message(&inner, depth + 1),
            _ => Some(text.clone()).filter(|t| !t.trim().is_empty()),
        },
        Value::Array(list) => list.iter().find_map(|v| find_message(v, depth + 1)),
        Value::Object(map) => ["message", "detail", "error", "errors", "json", "msg"]
            .iter()
            .filter_map(|key| map.get(*key))
            .find_map(|v| find_message(v, depth + 1)),
        _ => None,
    }
}

/// Checks a server address the user typed and drops trailing slashes. Sub-paths stay.
pub fn base_address(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or("The server address must start with http:// or https://, for example https://notes.example.com.")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Remove the user name and password from the server address.".into());
    }
    Ok(url[..Position::AfterPath].trim_end_matches('/').to_owned())
}

/// A key from the settings, or a sentence that says what is missing.
pub fn credential(payload: &Value, key: &str, label: &str) -> Result<String, String> {
    let value = ui::text(&payload["preferences"], key).trim();
    if value.is_empty() {
        return Err(format!("Add your {label} in the extension settings."));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(format!("The {label} contains spaces or characters that cannot be part of it. Paste it again in the extension settings."));
    }
    Ok(value.to_owned())
}

/// Ids that go into request paths and app links.
pub fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

// ---------------------------------------------------------------- screens

pub fn list(props: Value, children: Vec<Value>) -> Value {
    node("List", props, children)
}

pub fn setup(state: &mut Value, title: &str, text: &str) -> Value {
    let mut view = View::default();
    let ids = [view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    let root = list(json!({}), vec![ui::empty("List.EmptyView", &format!("Set up {title}"), text, &ids)]);
    view.finish(state, title, root)
}

/// A failed screen: what happened, Refresh, Open Settings and, inside a command, Back.
pub fn failed(state: &mut Value, title: &str, text: &str, back: bool) -> Value {
    failed_with(View::default(), state, title, text, back)
}

/// The same, keeping actions that are already in `view`.
pub fn failed_with(mut view: View, state: &mut Value, title: &str, text: &str, back: bool) -> Value {
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    ids.extend(view.actions.iter().filter_map(|a| a["id"].as_str()).filter(|id| *id != ids[0]).map(str::to_owned).collect::<Vec<_>>());
    ids.push(view.action("Open Settings", "settings", Value::Null));
    let mut root = list(json!({}), vec![ui::empty("List.EmptyView", "This did not work", text, &ids)]);
    if back {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, title, root)
}

pub fn detail(view: &mut View, markdown: String, metadata: Vec<Value>, back: bool) -> Value {
    let mut root = node("Detail", json!({"markdown": markdown}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = node("Detail.Metadata", json!({}), metadata);
    }
    if back {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    root
}

/// A metadata row, or nothing when the value is empty.
pub fn label(prefix: &str, title: &str, text: &str) -> Option<Value> {
    (!text.is_empty()).then(|| node(&format!("{prefix}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
}

pub fn tag_row(prefix: &str, title: &str, tags: &[String]) -> Option<Value> {
    (!tags.is_empty()).then(|| {
        let children = tags
            .iter()
            .map(|t| node(&format!("{prefix}.Metadata.TagList.Item"), json!({"text": t}), vec![]))
            .collect();
        node(&format!("{prefix}.Metadata.TagList"), json!({"title": title}), children)
    })
}

/// Adds the side pane of a list row.
pub fn pane(row: &mut Value, markdown: String, metadata: Vec<Value>) {
    let mut pane = node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !metadata.is_empty() {
        pane["metadata"] = node("List.Item.Detail.Metadata", json!({}), metadata);
    }
    row["children"] = json!([pane]);
}

/// Actions every screen shares.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    let done = match verb {
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .map(|_| sdk::unchanged())
            .map_err(|_| "Tezbar could not open the settings".to_owned()),
        "open" => ui::open_url(ctx, text).await,
        "copy" => match sdk::copy(ctx, text).await.and_then(|r| ui::checked(r, "")) {
            Ok(_) => Ok(sdk::no_view("Copied")),
            Err(_) => Err("Tezbar could not write to the clipboard".into()),
        },
        _ => return None,
    };
    // An `Err` would hide its reason behind a general message, so say it as a notice.
    Some(Ok(done.unwrap_or_else(|reason| sdk::no_view(&reason))))
}

/// Opens a link of an installed app. `target` is built from checked ids only.
pub async fn open_app(ctx: &ExtensionContext, target: &str, app: &str) -> CoreResult {
    match sdk::open(ctx, target).await.and_then(|r| ui::checked(r, "")) {
        Ok(_) => Ok(sdk::unchanged()),
        Err(_) => Ok(sdk::no_view(&format!("Could not open {app}. Is it installed?"))),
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

pub async fn selection(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

/// The frontmost browser tab as (address, title). macOS only: Windows has no public way
/// to ask a browser for its tab. Only running browsers are asked, because a question starts
/// the others, and each by itself, because one that is not installed fails.
#[cfg(target_os = "macos")]
pub async fn browser_tab() -> Option<(String, String)> {
    const SCRIPT: &str = r#"
function run() {
    ObjC.import("AppKit");
    const names = ["Google Chrome", "Brave Browser", "Microsoft Edge", "Arc", "Vivaldi", "Chromium", "Safari"];
    const front = ObjC.unwrap($.NSWorkspace.sharedWorkspace.frontmostApplication.localizedName);
    names.sort((a, b) => (b === front) - (a === front));
    for (const name of names) {
        try {
            const app = Application(name);
            if (!app.running() || app.windows.length === 0) continue;
            const window = app.windows[0];
            const tab = name === "Safari" ? window.currentTab : window.activeTab;
            const url = tab.url();
            if (url) return url + "\n" + (name === "Safari" ? tab.name() : tab.title());
        } catch (_) {}
    }
    return "";
}"#;
    let run = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"))
        .args(["-l", "JavaScript", "-e", SCRIPT])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(5), run).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (address, title) = text.trim().split_once('\n').unwrap_or((text.trim(), ""));
    Some((web_address(address)?, ui::clean_line(title, 500)))
}

#[cfg(not(target_os = "macos"))]
pub async fn browser_tab() -> Option<(String, String)> {
    None
}

/// `text` if it is one web address and nothing else.
pub fn web_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.contains(char::is_whitespace) {
        return None;
    }
    tezbar_port_kit::web::safe_link(text)
}

// ---------------------------------------------------------------- forms

/// Prepares `state["form"]`: what a failed save left behind goes over `defaults`.
pub async fn begin_form(ctx: &ExtensionContext, state: &mut Value, key: &str, defaults: Value) {
    let draft = match sdk::read_store(ctx, DRAFTS).await {
        Ok(store) => store[key].clone(),
        Err(_) => Value::Null,
    };
    let mut values = defaults;
    for (name, value) in draft["values"].as_object().into_iter().flatten() {
        values[name] = value.clone();
    }
    state["form"] = json!({
        "values": values, "draft": draft.is_object(),
        "unsure": draft["unsure"] == true, "sent": draft["values"],
    });
}

/// Takes over what the user typed and clears the old messages.
pub fn take_values(state: &mut Value, payload: &Value) -> Value {
    if !state["form"]["values"].is_object() {
        state["form"]["values"] = json!({});
    }
    for (name, value) in payload["formValues"].as_object().into_iter().flatten() {
        state["form"]["values"][name] = value.clone();
    }
    state["form"]["errors"] = json!({});
    state["form"]["error"] = Value::Null;
    state["form"]["values"].clone()
}

/// Puts new text into the form. If an older text is still waiting there, both are kept and
/// the answer is `false`: the user should look at them before anything is sent.
pub fn join_draft(state: &mut Value, field: &str, given: &str) -> bool {
    let old = text_of(&state["form"]["values"], field);
    if old.is_empty() || old == given.trim() {
        state["form"]["values"][field] = json!(given);
        return true;
    }
    state["form"]["values"][field] = json!(format!("{old}\n\n{given}"));
    state["form"]["error"] = json!("An earlier text was still waiting to be saved. Both are below. Remove what you do not need, then save.");
    false
}

/// Asks first when the same text may already have been saved by an attempt without an answer.
pub async fn may_send(ctx: &ExtensionContext, state: &Value) -> bool {
    let form = &state["form"];
    let same = form["sent"]
        .as_object()
        .is_some_and(|sent| sent.iter().all(|(name, value)| form["values"][name] == *value));
    if form["unsure"] != true || !same {
        return true;
    }
    confirm(
        ctx,
        "Save this again?",
        "The last try may have been saved even though no answer came back. Saving again could create a second copy.",
        "Save Again",
    )
    .await
}

/// After a failed save: the text stays in the form and on disk.
pub async fn keep_form(ctx: &ExtensionContext, state: &mut Value, key: &str, failure: &Failure) {
    let values = state["form"]["values"].clone();
    state["form"]["error"] = json!(failure.text);
    state["form"]["unsure"] = json!(failure.unsure);
    state["form"]["sent"] = values.clone();
    let (key, unsure) = (key.to_owned(), failure.unsure);
    // Without the copy on disk the form itself still holds the text.
    let _ = sdk::update_store(ctx, DRAFTS, move |store| {
        store[&key] = json!({"values": values, "unsure": unsure});
        Ok(())
    })
    .await;
}

pub async fn clear_form(ctx: &ExtensionContext, state: &mut Value, key: &str) {
    state["form"] = Value::Null;
    if sdk::read_store(ctx, DRAFTS).await.is_ok_and(|store| store.get(key).is_some()) {
        let key = key.to_owned();
        let _ = sdk::update_store(ctx, DRAFTS, move |store| {
            if let Some(map) = store.as_object_mut() {
                map.remove(&key);
            }
            Ok(())
        })
        .await;
    }
}

pub fn form_error(state: &mut Value, field: &str, text: &str) {
    state["form"]["errors"][field] = json!(text);
}

pub fn has_form_errors(state: &Value) -> bool {
    state["form"]["errors"].as_object().is_some_and(|e| !e.is_empty())
}

/// Builds the fields of `state["form"]`, each with its last value and error.
pub struct Fields {
    values: Value,
    errors: Value,
    pub nodes: Vec<Value>,
}

impl Fields {
    pub fn new(state: &Value) -> Self {
        let form = &state["form"];
        let mut fields = Self { values: form["values"].clone(), errors: form["errors"].clone(), nodes: vec![] };
        if let Some(error) = form["error"].as_str() {
            fields.note("Not saved", error);
            if form["unsure"] == true {
                fields.note("", "It may still have arrived. Check before you save it again.");
            }
        } else if form["draft"] == true {
            fields.note("Draft", "This text was not saved last time. Discard Draft removes it.");
        }
        fields
    }

    fn add(&mut self, kind: &str, id: &str, title: &str, mut props: Value, children: Vec<Value>) {
        props["id"] = json!(id);
        props["title"] = json!(title);
        if !self.values[id].is_null() {
            props["defaultValue"] = self.values[id].clone();
        }
        if self.errors[id].is_string() {
            props["error"] = self.errors[id].clone();
        }
        self.nodes.push(node(&format!("Form.{kind}"), props, children));
    }

    pub fn note(&mut self, title: &str, text: &str) {
        self.nodes.push(node("Form.Description", json!({"title": title, "text": text}), vec![]));
    }

    pub fn line(&mut self, id: &str, title: &str, placeholder: &str) -> &mut Self {
        self.add("TextField", id, title, json!({"placeholder": placeholder}), vec![]);
        self
    }

    pub fn area(&mut self, id: &str, title: &str, placeholder: &str) -> &mut Self {
        self.add("TextArea", id, title, json!({"placeholder": placeholder}), vec![]);
        self
    }

    pub fn files(&mut self, id: &str, title: &str) -> &mut Self {
        self.add("FilePicker", id, title, json!({"allowMultipleSelection": true, "canChooseDirectories": false}), vec![]);
        self
    }

    /// One of `options` as (value, title).
    pub fn choice(&mut self, id: &str, title: &str, options: &[(String, String)]) -> &mut Self {
        let known = options.iter().any(|(value, _)| self.values[id] == value.as_str());
        if !known {
            self.values[id] = options.first().map_or(Value::Null, |(value, _)| json!(value));
        }
        let children = options
            .iter()
            .map(|(value, title)| node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
            .collect();
        self.add("Dropdown", id, title, json!({}), children);
        self
    }

    /// Several of `names`. The picker shows the values themselves, so names are the values.
    pub fn picks(&mut self, id: &str, title: &str, names: &[String]) -> &mut Self {
        let children = names
            .iter()
            .map(|name| node("Form.TagPicker.Item", json!({"value": name, "title": name}), vec![]))
            .collect();
        self.add("TagPicker", id, title, json!({}), children);
        self
    }

    /// Marks the field added last; the app checks it before sending.
    pub fn required(&mut self) {
        if let Some(last) = self.nodes.last_mut() {
            last["props"]["required"] = json!(true);
        }
    }
}

pub fn form_view(mut view: View, state: &mut Value, title: &str, fields: Fields, back: bool) -> Value {
    if state["form"]["draft"] == true || state["form"]["error"].is_string() {
        view.action("Discard Draft", "discard", Value::Null);
    }
    view.action("Open Settings", "settings", Value::Null);
    let mut root = node("Form", json!({}), fields.nodes);
    if back {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, title, root)
}

pub fn text_of(values: &Value, key: &str) -> String {
    ui::text(values, key).trim().to_owned()
}

/// Selected names of a tag picker.
pub fn picked(values: &Value, key: &str) -> Vec<String> {
    match &values[key] {
        Value::Array(list) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        Value::String(one) if !one.is_empty() => vec![one.clone()],
        _ => vec![],
    }
}

/// Splits typed tags at commas, new lines and `#`, without repeats.
pub fn split_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = vec![];
    for part in text.split([',', '\n', '#', '，']) {
        let tag = ui::clean_line(part, 200);
        if !tag.is_empty() && !tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag);
        }
    }
    tags
}

// ---------------------------------------------------------------- dates and text

#[derive(Debug, PartialEq)]
pub enum When {
    Day(NaiveDate),
    Moment(DateTime<Utc>),
}

impl When {
    pub fn iso(&self) -> String {
        match self {
            When::Day(day) => format!("{day}T00:00:00.000Z"),
            When::Moment(at) => at.to_rfc3339_opts(SecondsFormat::Millis, true),
        }
    }
}

/// Reads a typed date, with or without a time. Times are local.
pub fn parse_when(text: &str, today: NaiveDate) -> Result<Option<When>, String> {
    let text = text.trim();
    let day = match text.to_lowercase().as_str() {
        "" => return Ok(None),
        "today" => Some(today),
        "tomorrow" => today.succ_opt(),
        _ => ["%Y-%m-%d", "%d.%m.%Y", "%Y/%m/%d"].iter().find_map(|f| NaiveDate::parse_from_str(text, f).ok()),
    };
    if let Some(day) = day {
        return Ok(Some(When::Day(day)));
    }
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Ok(Some(When::Moment(at.with_timezone(&Utc))));
    }
    ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%d.%m.%Y %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
        .and_then(|at| Local.from_local_datetime(&at).earliest())
        .map(|at| Some(When::Moment(at.with_timezone(&Utc))))
        .ok_or_else(|| "Write the date as 2026-01-31, or with a time as 2026-01-31 14:30".into())
}

pub fn local_time(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|at| at.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub fn local_day(iso: &str) -> String {
    ui::clean_line(local_time(iso).split(' ').next().unwrap_or_default(), 10)
}

/// At most `max` characters, with an ellipsis when something was cut.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

pub fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().map(|l| l.trim_start_matches(['#', '>', '-', '*', ' ']).trim()).find(|l| !l.is_empty());
    clip(&ui::clean_line(line.unwrap_or_default(), 2000), max)
}

/// The user's own Markdown, kept as Markdown but without loading remote pictures or HTML.
pub fn note_markdown(text: &str) -> String {
    let text = ui::bounded(text, 400_000);
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    for line in text.lines() {
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            fenced = !fenced;
            out.push_str(line);
        } else if fenced {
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
        if !tag[1..].starts_with(|c: char| c.is_alphabetic() || matches!(c, '/' | '!')) {
            out.push('<');
            rest = &tag[1..];
            continue;
        }
        let Some(close) = tag.find('>') else {
            rest = tag;
            break;
        };
        let name = tag[1..close].trim_start_matches('/').split([' ', '/']).next().unwrap_or_default().to_ascii_lowercase();
        if matches!(name.as_str(), "p" | "br" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "tr") && !out.ends_with('\n') {
            out.push('\n');
        }
        rest = &tag[close + 1..];
    }
    out.push_str(rest);
    entities(&out)
}

pub fn entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// A picture as a data address, if the bytes really are a picture of a kind the app draws.
pub fn picture(bytes: &[u8]) -> Option<String> {
    let mime = match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

pub fn bytes_text(count: f64) -> String {
    let mut size = count.max(0.0);
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = next;
    }
    if unit == "B" { format!("{size:.0} B") } else { format!("{size:.1} {unit}") }
}

/// The rows of `value[key]`, or nothing if it is not a list.
pub fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

pub fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.to_owned(), v)).collect::<Map<_, _>>())
}

/// Keeps the search field of a failed list that the service searches, so the text can be corrected.
pub fn still_searchable(mut reply: Value) -> Value {
    let props = &mut reply["root"]["props"];
    (props["__hasServerSearch"], props["filtering"]) = (json!(true), json!(false));
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply { status, headers: Default::default(), body: body.into() }
    }

    #[test]
    fn a_failed_search_can_be_corrected() {
        let props = |reply: Value| reply["root"]["props"].clone();
        assert_eq!(props(failed(&mut json!({}), "Notes", "No answer", false)), json!({}));
        let kept = still_searchable(failed(&mut json!({}), "Notes", "No answer", false));
        assert_eq!(props(kept), json!({"__hasServerSearch": true, "filtering": false}));
    }

    #[test]
    fn addresses_keep_the_sub_path_and_lose_the_slash() {
        for (raw, want) in [
            ("https://a.example/", "https://a.example"),
            (" http://10.0.0.5:3000 ", "http://10.0.0.5:3000"),
            ("https://a.example/notes//?x=1#y", "https://a.example/notes"),
            ("http://[::1]:5230/sub/", "http://[::1]:5230/sub"),
        ] {
            assert_eq!(base_address(raw).unwrap(), want);
        }
        for bad in ["", "a.example", "localhost:3000", "ftp://a.example", "https://u:p@a.example", "http://"] {
            assert!(base_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn server_reasons_are_found_and_secrets_removed() {
        let body = r#"{"error":{"message":"[{\"message\":\"Bad key sk-secret\"}]"}}"#;
        let text = explain(&reply(400, body), "Notes", &["sk-secret"]);
        assert_eq!(text, "Notes did not accept the request (HTTP 400). The server said: Bad key ***");
        assert!(!explain(&reply(500, "<html>x</html>"), "Notes", &[]).contains("html"));
        assert!(!explain(&reply(401, "sk"), "Notes", &[]).contains("said"));
        assert!(explain(&reply(404, &"ж".repeat(5000)), "Notes", &[]).chars().count() < 400);
    }

    #[test]
    fn dates() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        assert_eq!(parse_when("", today), Ok(None));
        assert_eq!(parse_when("Tomorrow", today).unwrap().unwrap().iso(), "2027-01-01T00:00:00.000Z");
        assert_eq!(parse_when("31.01.2026", today).unwrap().unwrap().iso(), "2026-01-31T00:00:00.000Z");
        assert_eq!(parse_when("2026-01-31T10:00:00+02:00", today).unwrap().unwrap().iso(), "2026-01-31T08:00:00.000Z");
        assert!(matches!(parse_when("2026-01-31 10:00", today), Ok(Some(When::Moment(_)))));
        for bad in ["2026-02-30", "soon", "завтра 🙂"] {
            assert!(parse_when(bad, today).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!(clip("привет", 3), "при…");
        assert_eq!(clip("🙂🙂", 2), "🙂🙂");
        assert_eq!(first_line("\n\n## Заголовок\ntext", 50), "Заголовок");
        assert_eq!(split_tags("a, #Б\nб ,,a"), ["a", "Б"]);
    }

    #[test]
    fn notes_stay_markdown_without_pictures_or_html() {
        let shown = note_markdown("**b** ![x](https://t.example/p.png) <img src=x> `<i>`\n```\n<b>\n```");
        assert!(shown.contains("**b** \\![x]"));
        assert!(shown.contains("\\<img src=x> `<i>`"));
        assert!(shown.contains("\n<b>\n"));
    }

    #[test]
    fn html_becomes_text() {
        assert_eq!(strip_html("<p>a &amp; b</p><p>ю</p>").trim(), "a & b\nю");
        assert_eq!(strip_html("1 < 2 & unclosed <b"), "1 < 2 & unclosed <b");
        assert_eq!(strip_html("<ж>x"), "x");
        assert_eq!(strip_html("a < b <i>c</i>"), "a < b c");
    }

    #[test]
    fn only_real_pictures_are_shown() {
        assert!(picture(b"<svg onload=x>").is_none());
        assert!(picture(b"").is_none());
        assert!(picture(&[0x89, b'P', b'N', b'G', 1]).unwrap().starts_with("data:image/png;base64,"));
        assert_eq!(bytes_text(1536.0), "1.5 KB");
    }
}
