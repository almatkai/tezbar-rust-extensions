//! What the ten extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Map, Value};
use std::{future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::{Host, Url};

pub use ui::{text, View};

/// Rows shown at once; the list asks for the next page when the selection nears its end.
pub const PAGE: u64 = 100;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// Where to get what is missing: label and address.
    pub link: Option<(String, String)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self::titled("Something Went Wrong", message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), settings: false, link: None }
    }

    pub fn setup(title: &str, message: impl Into<String>, link: Option<(&str, &str)>) -> Self {
        let link = link.map(|(label, url)| (label.into(), url.into()));
        Self { settings: true, link, ..Self::titled(title, message) }
    }

    fn json(&self) -> Value {
        let link = self.link.as_ref().map(|(label, url)| json!([label, url]));
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": link})
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String, String),
    Push(Value),
    /// Leave this screen, refresh the one below and show a success message there.
    #[cfg_attr(not(windows), allow(dead_code))]
    Done(String, String),
    Reply(Value),
}

pub struct Page {
    pub title: String,
    pub root: Value,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root }
    }
}

pub trait App: Sync {
    /// Wait this long after a key press before searching. A newer key press cancels the wait.
    const DEBOUNCE: u64 = 0;

    fn home(&self, payload: &Value) -> Value;

    /// Fetches what `screen` shows. `screen["why"]` is `open`, `refresh`, `search`, `more` or
    /// `choice`, so that a filter can be answered from what is already there.
    fn load(
        &self,
        ctx: &ExtensionContext,
        payload: &Value,
        screen: &mut Value,
    ) -> impl Future<Output = Result<(), Fault>> + Send;

    fn draw(&self, screen: &Value, view: &mut View) -> Page;

    fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> impl Future<Output = Result<After, Fault>> + Send;
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value, why: &str) {
    let mut screen = top(state);
    screen["why"] = json!(why);
    screen["fault"] = match app.load(ctx, payload, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Try Again", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        search_list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({}))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        detail(&markdown, &[], ids)
    };
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page = if screen["fault"].is_object() {
        fault_page(&screen, &mut view)
    } else {
        app.draw(&screen, &mut view)
    };
    if screen["server"] == true && !text(&screen, "query").is_empty() {
        // The app reads this once, when the command opens with a query from its argument.
        page.root["props"]["searchText"] = screen["query"].clone();
    }
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &page.title, page.root)
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => copy_now(ctx, text(data, "text"), text(data, "said")).await,
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .and_then(|reply| ui::checked(reply, "Tezbar could not open the settings"))
            .map(|_| sdk::unchanged()),
        _ => return None,
    })
}

pub async fn copy_now(ctx: &ExtensionContext, value: &str, said: &str) -> CoreResult {
    ui::copy_text(ctx, value, said).await
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["stack"] = json!([app.home(payload)]);
            load(app, ctx, payload, state, "open").await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            if A::DEBOUNCE > 0 {
                tokio::time::sleep(Duration::from_millis(A::DEBOUNCE)).await;
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            put(state, screen);
            load(app, ctx, payload, state, "search").await;
        }
        "extension:load-more" if top(state)["more"] == true => load(app, ctx, payload, state, "more").await,
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    if let Some(done) = common(ctx, &verb, &data).await {
        return done;
    }
    let after = match verb.as_str() {
        "back" => {
            pop(state);
            After::Redraw
        }
        "refresh" => After::Reload,
        "push" => After::Push(data),
        // A dropdown: remember the choice, in the store as well when it should outlive the session.
        "choose" => {
            let (key, value) = (text(&data, "key").to_owned(), payload["formValues"]["value"].clone());
            let mut screen = top(state);
            screen[key.as_str()] = value.clone();
            put(state, screen);
            if data["keep"] == true {
                keep(ctx, &key, value).await?;
            }
            load(app, ctx, payload, state, "choice").await;
            After::Redraw
        }
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, &verb, data, payload, &mut screen).await;
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
            }
        }
    };
    Ok(match after {
        After::Stay => sdk::unchanged(),
        After::Reply(reply) => reply,
        After::Redraw => draw(app, state),
        After::Said(title, message) => with_toast(draw(app, state), &title, &message, true),
        After::Reload => {
            load(app, ctx, payload, state, "refresh").await;
            draw(app, state)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, payload, state, "open").await;
            draw(app, state)
        }
        After::Done(title, message) => {
            pop(state);
            load(app, ctx, payload, state, "refresh").await;
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

/// Saves a view choice, such as a sort order.
pub async fn keep(ctx: &ExtensionContext, key: &str, value: Value) -> Result<(), String> {
    let key = key.to_owned();
    sdk::update_store(ctx, "choices", move |store| {
        store[key.as_str()] = value;
        Ok(())
    })
    .await
    .map(|_| ())
    .map_err(|_| "Your choice could not be saved on this computer".into())
}

/// A saved view choice, or null.
pub async fn kept(ctx: &ExtensionContext, key: &str) -> Value {
    sdk::read_store(ctx, "choices").await.map(|mut store| store[key].take()).unwrap_or_default()
}

/// Asks before something that cannot be undone or that others will notice.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": ui::clean_line(title, 300), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The strings of a JSON list, cleaned; anything else in it is left out.
pub fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(|s| ui::clean_line(s, 200)).filter(|s| !s.is_empty()).collect()
}

pub fn preference<'a>(payload: &'a Value, name: &str) -> &'a str {
    text(&payload["preferences"], name).trim()
}

pub fn when(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim()).ok().map(|t| t.with_timezone(&Utc))
}

pub fn day(raw: &str) -> String {
    when(raw).map_or_else(String::new, |t| t.with_timezone(&Local).format("%b %-d, %Y").to_string())
}

/// `1234567` as `1,234,567`.
pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The host in a name, an address with a path, or a full URL: lower case and ASCII.
/// `None` for an IP address and for anything that cannot be a DNS name.
pub fn hostname(input: &str) -> Option<String> {
    let input = input.trim();
    let address = if input.contains("://") { input.to_owned() } else { format!("https://{input}") };
    let url = Url::parse(&address).ok()?;
    // A scheme of its own, such as ftp, leaves the host unparsed. The web rules fit every name.
    let url = if matches!(url.scheme(), "http" | "https") {
        url
    } else {
        Url::parse(&format!("https://{}", url.host_str()?)).ok()?
    };
    let Some(Host::Domain(host)) = url.host() else { return None };
    let host = host.trim_end_matches('.').to_lowercase();
    let good = host.len() <= 253 && host.split('.').all(|label| (1..=63).contains(&label.len()));
    good.then_some(host)
}

/// Letters, digits and inner hyphens only, as registries require.
pub fn registrable_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn icon(name: &str, tint: &str) -> Value {
    json!({"source": format!("raycast-{name}"), "tintColor": tint})
}

#[derive(Default)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 300);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &ui::clean_line(self.subtitle, 300), None, self.actions);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let filled = |a: &Value| a["text"].as_str().is_some_and(|s| !s.is_empty());
        item["props"]["accessories"] = self.accessories.into_iter().filter(filled).collect();
        if !self.keywords.is_empty() {
            item["props"]["keywords"] = json!(self.keywords);
        }
        item
    }
}

/// A List whose search text goes to the extension.
pub fn search_list(children: Vec<Value>, props: Value) -> Value {
    let mut root = ui::node("List", props, children);
    root["props"]["__hasServerSearch"] = json!(true);
    root["props"]["filtering"] = json!(false);
    root
}

/// One line of the metadata beside a text.
pub enum Meta {
    Label(&'static str, String),
    Link(&'static str, String, String),
    Tags(&'static str, Vec<String>),
}

/// Empty lines are left out, and so are links that are not safe to open.
fn panel(prefix: &str, rows: &[Meta]) -> Option<Value> {
    let node = |kind: &str, props: Value, children| ui::node(&format!("{prefix}.{kind}"), props, children);
    let rows: Vec<Value> = rows
        .iter()
        .filter_map(|row| match row {
            Meta::Label(title, value) => {
                let value = ui::clean_line(value, 1000);
                (!value.is_empty()).then(|| node("Label", json!({"title": title, "text": value}), vec![]))
            }
            Meta::Link(title, shown, target) => {
                let target = tezbar_port_kit::web::safe_link(target)?;
                Some(node("Link", json!({"title": title, "text": ui::clean_line(shown, 300), "target": target}), vec![]))
            }
            Meta::Tags(title, tags) => {
                let tag = |tag: &String| node("TagList.Item", json!({"text": tag}), vec![]);
                (!tags.is_empty())
                    .then(|| node("TagList", json!({"title": title}), tags.iter().take(100).map(tag).collect()))
            }
        })
        .collect();
    (!rows.is_empty()).then(|| ui::node(prefix, json!({}), rows))
}

pub fn detail(markdown: &str, rows: &[Meta], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    if let Some(metadata) = panel("Detail.Metadata", rows) {
        root["metadata"] = metadata;
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: &[Meta]) {
    let mut node = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if let Some(metadata) = panel("List.Item.Detail.Metadata", rows) {
        node["metadata"] = metadata;
    }
    item["children"] = json!([node]);
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": ["cmd"], "key": "r"});
    }
    id
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A dropdown whose choice is kept in `screen[key]`, and with `keep` also between sessions.
pub fn choice(view: &mut View, tooltip: &str, key: &str, selected: &str, keep: bool, options: &[(&str, &str)]) -> Value {
    let id = view.callback("choose", json!({"key": key, "keep": keep}));
    let option = |(value, title): &(&str, &str)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    ui::node(
        "List.Dropdown",
        json!({"tooltip": tooltip, "value": selected, "actionId": id}),
        options.iter().map(option).collect(),
    )
}

/// A form field. What was typed before a failed attempt and its error come back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: &str, extra: Value) -> Value {
    let typed = screen["values"][id].as_str().unwrap_or(default);
    let mut props = json!({"id": id, "title": title, "defaultValue": typed});
    if let Some(error) = screen["errors"][id].as_str() {
        props["error"] = json!(error);
    }
    for (name, value) in extra.as_object().into_iter().flatten() {
        props[name] = value.clone();
    }
    ui::node(&format!("Form.{kind}"), props, vec![])
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Keeps what was typed for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = Value::Null;
}

/// Says which field is wrong, beside the field and as a notice.
pub fn invalid(screen: &mut Value, field: &str, message: impl Into<String>) -> Fault {
    let message = message.into();
    screen["errors"] = Map::from_iter([(field.to_owned(), json!(message))]).into();
    Fault::titled("Check the Form", message)
}

/// Runs `work` for every item at the same time and answers in the order given.
pub async fn together<T, R, F, Fut>(items: Vec<T>, work: F) -> Vec<R>
where
    R: Send + 'static,
    F: Fn(T) -> Fut,
    Fut: Future<Output = R> + Send + 'static,
{
    let mut running = tokio::task::JoinSet::new();
    for (index, item) in items.into_iter().enumerate() {
        let job = work(item);
        running.spawn(async move { (index, job.await) });
    }
    let mut done = vec![];
    while let Some(result) = running.join_next().await {
        done.extend(result.ok());
    }
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_found_in_what_people_paste() {
        for (input, expected) in [
            (" Example.COM ", Some("example.com")),
            ("https://www.example.com/a?b#c", Some("www.example.com")),
            ("example.com:8443/x", Some("example.com")),
            ("ftp://files.example.com/x", Some("files.example.com")),
            ("_dmarc.example.com.", Some("_dmarc.example.com")),
            ("пример.рф", Some("xn--e1afmkfd.xn--p1ai")),
            ("8.8.8.8", None),
            ("", None),
            ("two words.com", None),
            ("a..b", None),
            ("😀", Some("xn--e28h")),
        ] {
            assert_eq!(hostname(input).as_deref(), expected, "{input}");
        }
        assert_eq!(hostname(&format!("{}.com", "a".repeat(64))), None);
        assert_eq!(hostname(&"a.".repeat(5000)), None);
    }

    #[test]
    fn labels_follow_registry_rules() {
        for good in ["a", "my-name", "xn--e1afmkfd", "1st"] {
            assert!(registrable_label(good), "{good}");
        }
        for bad in ["", "-a", "a-", "a_b", "Имя", "A"] {
            assert!(!registrable_label(bad), "{bad}");
        }
    }

    #[test]
    fn numbers_are_grouped() {
        for (number, expected) in [(0, "0"), (999, "999"), (1000, "1,000"), (1234567, "1,234,567")] {
            assert_eq!(thousands(number), expected);
        }
    }

    #[test]
    fn metadata_leaves_out_what_is_empty_or_unsafe() {
        let rows = [
            Meta::Label("A", " ".into()),
            Meta::Link("B", "x".into(), "javascript:alert(1)".into()),
            Meta::Tags("C", vec![]),
            Meta::Label("D", "yes".into()),
        ];
        let panel = panel("Detail.Metadata", &rows).unwrap();
        assert_eq!(array(&panel["children"]).len(), 1);
        assert_eq!(panel["children"][0]["props"]["title"], "D");
    }

    #[test]
    fn a_wrong_field_keeps_what_was_typed() {
        let mut screen = json!({});
        typed(&mut screen, &json!({"formValues": {"name": "имя"}}));
        let fault = invalid(&mut screen, "name", "Bad");
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "name", "Name", &screen, "", json!({"placeholder": "p"}));
        assert_eq!(
            node["props"],
            json!({"id": "name", "title": "Name", "defaultValue": "имя", "error": "Bad", "placeholder": "p"})
        );
    }
}
