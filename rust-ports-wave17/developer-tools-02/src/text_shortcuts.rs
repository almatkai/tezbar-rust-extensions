//! Text Shortcuts: changes the selected or copied text with built-in and own shortcuts.
mod library;
mod steps;
pub mod tray;

use crate::shared::{self, ACTION, REFRESH, RUN};
use library::{Library, Shortcut, TAGS};
use serde_json::{json, Value};
use steps::Step;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const ICONS: &[&str] = &[
    "Text", "Bolt", "Star", "Heart", "Pencil", "Wand", "Hammer", "Terminal", "Code", "Link", "Hashtag", "AtSymbol", "Paragraph",
    "QuoteBlock", "BulletPoints", "Clock", "Calendar", "Globe", "Envelope", "Message", "Person", "Tag", "Bookmark", "Folder",
    "BlankDocument", "Clipboard", "Trash", "Eraser", "Uppercase", "Lowercase", "Lock", "Key", "Lightbulb", "Rocket", "Flag", "Pin",
];
const COLORS: &[&str] = &["blue", "green", "magenta", "orange", "purple", "red", "yellow", "primary-text", "secondary-text"];
const MOST_STEPS: usize = 20;
/// How much of a result the preview shows.
const PREVIEW: usize = 2000;

/// Takes the selection or the copied text, runs the steps and pastes or copies the result.
async fn work_on_text(ctx: &ExtensionContext, steps: &[Step], copies: bool) -> Result<(), String> {
    let input = shared::selection_or_clipboard(ctx, true).await?;
    let steps = steps.to_vec();
    let result = shared::compute(move || steps::run(&input, &steps, chrono::Local::now())).await??;
    if copies { shared::copy(ctx, &result).await } else { shared::paste(ctx, &result).await }
}

fn copies(payload: &Value) -> bool {
    shared::setting(payload, "primaryAction") == "Copy"
}

/// Titles of the main and the other way to use a result.
fn ways(payload: &Value) -> [(&'static str, bool); 2] {
    let ways = [("Paste to Active App", false), ("Copy to Clipboard", true)];
    if copies(payload) { [ways[1], ways[0]] } else { ways }
}

async fn run(ctx: &ExtensionContext, payload: &Value, steps: &[Step], copies: bool) -> CoreResult {
    shared::step_aside(ctx).await?;
    let done = work_on_text(ctx, steps, copies).await;
    shared::back_on_error(ctx, done).await?;
    if !shared::switched_on(payload, "closeMainWindow", true) {
        shared::come_back(ctx).await;
    }
    Ok(ui::hud(if copies { "Copied to the clipboard" } else { "Pasted" }))
}

// ---------------------------------------------------------------- Editor

/// The shortcut in the form. Every step keeps the key that its fields are named after.
fn draft(state: &Value) -> Shortcut {
    serde_json::from_value(state["draft"].clone()).unwrap_or_default()
}

fn keys(state: &Value) -> Vec<u64> {
    state["keys"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect()
}

fn edit(state: &mut Value, shortcut: Shortcut) {
    let start = state["next"].as_u64().unwrap_or_default();
    let keys: Vec<u64> = (start..).take(shortcut.steps.len()).collect();
    state["next"] = json!(start + keys.len() as u64);
    (state["draft"], state["keys"], state["screen"]) = (json!(shortcut), json!(keys), json!("form"));
}

fn blank() -> Shortcut {
    Shortcut { icon: "Text".into(), color: "raycast-blue".into(), steps: vec![Step::new(steps::TEMPLATE, &["$TEXT$"])], ..Shortcut::default() }
}

/// Keeps what the form holds before it is drawn anew.
fn absorb(state: &mut Value, sent: &Value) {
    let mut shortcut = draft(state);
    let given = |id: &str| sent[id].as_str().map(str::to_owned);
    for (id, field) in [("name", &mut shortcut.name), ("icon", &mut shortcut.icon), ("color", &mut shortcut.color)] {
        if let Some(value) = given(id) {
            *field = value;
        }
    }
    if sent["tags"].is_array() {
        shortcut.tags = shared::strings(&sent["tags"]).into_iter().filter(|tag| TAGS.contains(&tag.as_str())).collect();
    }
    for (key, step) in keys(state).into_iter().zip(&mut shortcut.steps) {
        for (at, value) in step.content.iter_mut().enumerate() {
            if let Some(text) = given(&format!("step{key}-{at}")) {
                *value = text;
            }
        }
    }
    state["draft"] = json!(shortcut);
}

fn step_fields(key: u64, at: usize, step: &Step, fields: &mut Vec<Value>) {
    let id = |part: usize| format!("step{key}-{part}");
    let value = |part: usize| step.content.get(part).map(String::as_str).unwrap_or_default();
    let title = format!("{}. {}", at + 1, step.kind);
    let choice = |options: &[&'static str]| shared::choices(&id(0), &title, value(0), options.iter().map(|name| (*name, *name)));
    match step.kind.as_str() {
        steps::DELETE => fields.push(shared::field("Form.TextField", &id(0), &title, value(0), "Text, or a pattern such as /\\d+/g")),
        steps::REPLACE => {
            fields.push(shared::field("Form.TextField", &id(0), &title, value(0), "Text, or a pattern such as /\\s+/g"));
            fields.push(shared::field("Form.TextField", &id(1), "With", value(1), "New text; $1 is the first group of a pattern"));
        }
        steps::TEMPLATE => {
            fields.push(shared::field("Form.TextArea", &id(0), &title, value(0), "- $LINE$"));
            fields.push(shared::description("Variables", steps::VARIABLES));
        }
        steps::CASE => fields.push(choice(steps::CASES)),
        steps::CODER => fields.push(choice(steps::CODERS)),
        _ => fields.push(choice(steps::TRANSFORMS)),
    }
}

fn form(command: &str, payload: &Value, state: &mut Value) -> Value {
    let shortcut = draft(state);
    let mut view = View::default();
    let now = command == "run-shortcut-now";
    let mut ids = vec![];
    let mut fields = vec![];
    let title = if now {
        for (title, copies) in ways(payload) {
            ids.push(view.submit(title, "run", copies));
        }
        fields.push(shared::description("", "The steps change the selected text, or the copied text if nothing is selected."));
        "Run Shortcut Now"
    } else {
        ids.push(view.submit("Save Shortcut", "save", Value::Null));
        fields.push(shared::field("Form.TextField", "name", "Name", &shortcut.name, "Name of the shortcut"));
        fields.push(shared::choices("icon", "Icon", &shortcut.icon, ICONS.iter().map(|name| (*name, *name))));
        let colors: Vec<(String, String)> = COLORS.iter().map(|name| (format!("raycast-{name}"), name.replace('-', " "))).collect();
        fields.push(shared::choices("color", "Icon Color", &shortcut.color, colors.iter().map(|(value, title)| (value.as_str(), title.as_str()))));
        let tags = TAGS.iter().map(|tag| ui::node("Form.TagPicker.Item", json!({"value": tag, "title": tag}), vec![])).collect();
        fields.push(ui::node("Form.TagPicker", json!({"id": "tags", "title": "Tags", "defaultValue": shortcut.tags}), tags));
        if shortcut.id.is_empty() { "Create Shortcut" } else { "Edit Shortcut" }
    };
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    for (at, (key, step)) in keys(state).into_iter().zip(&shortcut.steps).enumerate() {
        step_fields(key, at, step, &mut fields);
    }
    if shortcut.steps.is_empty() {
        fields.push(shared::description("Steps", "Add the first step with one of the actions."));
    }
    if shortcut.steps.len() < MOST_STEPS {
        for (kind, key) in steps::KINDS.into_iter().zip(["d", "e", "n", "r", "t", "l"]) {
            ids.push(view.submit(&format!("Add Step: {kind}"), "add", kind));
            shared::shortcut(&mut view, &["cmd"], key);
        }
    }
    if !shortcut.steps.is_empty() {
        ids.push(view.submit("Remove Last Step", "drop", 1));
        ids.push(view.submit("Remove All Steps", "drop", MOST_STEPS as u64));
    }
    let mut props = json!({"navigationTitle": title, "actionIds": ids});
    if command == "shortcut-library" {
        props["backActionId"] = json!(view.callback("library", Value::Null));
    }
    shared::finish(view, state, title, ui::node("Form", props, fields))
}

/// The steps of the form, if all of them can run.
fn checked(state: &Value) -> Result<Shortcut, String> {
    let shortcut = draft(state);
    if shortcut.steps.is_empty() {
        return Err("Add at least one step".into());
    }
    match shortcut.steps.iter().enumerate().find_map(|(at, step)| Some((at + 1, step.problem()?))) {
        Some((at, problem)) => Err(format!("Step {at} {problem}")),
        None => Ok(shortcut),
    }
}

async fn save(ctx: &ExtensionContext, state: &Value) -> Result<(), String> {
    let mut shortcut = draft(state);
    shortcut.name = ui::clean_line(&shortcut.name, 200);
    if shortcut.name.is_empty() {
        return Err("Give the shortcut a name".into());
    }
    let checked = shared::compute({
        let state = state.clone();
        move || checked(&state)
    });
    shortcut.steps = checked.await??.steps;
    if shortcut.tags.is_empty() {
        shortcut.tags = vec!["Other".into()];
    }
    library::save(ctx, shortcut).await?;
    tray::refresh(ctx).await;
    Ok(())
}

// ---------------------------------------------------------------- Library

fn detail(shortcut: &Shortcut, sample: &str) -> Value {
    let result = steps::run(sample, &shortcut.steps, chrono::Local::now());
    let mut text = match &result {
        Ok(result) if result.len() > PREVIEW => format!("{}\n…", shared::fence(shared::head(result, PREVIEW), "")),
        Ok(result) => shared::fence(result, ""),
        Err(reason) => ui::escape_markdown(reason),
    };
    if sample.is_empty() {
        text.push_str("\n\nCopy a text to see what this shortcut makes of it.");
    }
    let row = |title: &str, value: &str| shared::label("List.Item.Detail", title, value);
    let mut rows = vec![row("Tags", &shortcut.tags.join(", "))];
    for step in &shortcut.steps {
        let content: Vec<String> = step.content.iter().map(|part| shared::glimpse(part, 60)).collect();
        rows.push(row(&step.kind, &content.join(" → ")));
    }
    let metadata = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": text}), vec![]);
    panel["metadata"] = metadata;
    panel
}

struct Look<'a> {
    payload: &'a Value,
    grid: bool,
    sample: String,
    common: Vec<String>,
}

fn row(view: &mut View, shortcut: &Shortcut, look: &Look) -> Value {
    let mut ids: Vec<String> = ways(look.payload)
        .into_iter()
        .map(|(title, copies)| view.action(title, "use", json!([shortcut.id, copies])))
        .collect();
    if !shortcut.builtin {
        ids.push(view.action("Edit Shortcut", "edit", shortcut.id.as_str()));
        shared::shortcut(view, &["cmd"], "e");
    }
    ids.extend(look.common.iter().take(1).cloned());
    if !shortcut.builtin {
        ids.push(view.action("Remove Shortcut", "remove", shortcut.id.as_str()));
        ids.push(view.action("Remove All Shortcuts", "remove-all", Value::Null));
    }
    ids.extend(look.common.iter().skip(1).cloned());
    let icon = shared::icon(&shortcut.icon, &shortcut.color);
    if look.grid {
        let props = json!({"id": shortcut.id, "title": shortcut.name, "content": icon, "keywords": shortcut.tags, "actionIds": ids});
        return ui::node("Grid.Item", props, vec![]);
    }
    let mut row = ui::list_item(&shortcut.id, &shortcut.name, "", None, ids);
    row["props"]["icon"] = icon;
    row["props"]["keywords"] = json!(shortcut.tags);
    if shared::switched_on(look.payload, "showTag", true) {
        row["props"]["accessories"] = json!([{"tag": shortcut.tags.first()}]);
    }
    if shared::switched_on(look.payload, "showDetail", true) {
        row["children"] = json!([detail(shortcut, &look.sample)]);
    }
    row
}

fn gallery(payload: &Value, state: &mut Value, own: &[Shortcut], ready: &[Shortcut]) -> Value {
    let mut view = View::default();
    let create = view.action("Create Shortcut", "create", Value::Null);
    shared::shortcut(&mut view, &["cmd"], "n");
    let common = vec![
        create,
        view.action("Reset Ranking", "reset", Value::Null),
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let grid = shared::setting(payload, "layout") != "List";
    let kind = if grid { "Grid" } else { "List" };
    let tag = ui::text(state, "tag").to_owned();
    let look = Look { payload, grid, sample: ui::text(state, "sample").to_owned(), common };
    let options = [("", "All")].into_iter().chain(TAGS.iter().map(|tag| (*tag, *tag)));
    let filter = view.dropdown("Filter by Tag", &tag, "tag", options);
    let mut children = vec![];
    for (title, list) in [("Custom", own), ("Built-in", ready)] {
        let found = list.iter().filter(|shortcut| tag.is_empty() || shortcut.tags.contains(&tag));
        let rows: Vec<Value> = found.take(1000).map(|shortcut| row(&mut view, shortcut, &look)).collect();
        if !rows.is_empty() {
            children.push(ui::node(&format!("{kind}.Section"), json!({"title": title}), rows));
        }
    }
    if children.is_empty() {
        children.push(ui::empty(&format!("{kind}.EmptyView"), "No shortcuts here", "Create one, or choose another tag.", &look.common));
    }
    let mut props = json!({"searchBarPlaceholder": "Search shortcuts", "searchBarAccessory": filter, "filtering": true});
    if grid {
        props["columns"] = json!(shared::setting(payload, "columns").parse::<u8>().unwrap_or(8).clamp(1, 8));
        let inset = shared::setting(payload, "itemInset");
        if !inset.is_empty() {
            props["inset"] = json!(inset);
        }
    } else {
        props["isShowingDetail"] = json!(shared::switched_on(payload, "showDetail", true));
    }
    shared::finish(view, state, "Shortcut Library", ui::node(kind, props, children))
}

async fn show_library(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    state["screen"] = json!("library");
    let library = Library::open(ctx).await?;
    if state["tag"].is_null() {
        let kept = if shared::switched_on(payload, "rememberTag", true) { library.tag() } else { "" };
        state["tag"] = json!(kept);
    }
    let (own, ready) = library.sorted(&payload["preferences"]);
    let (payload, before) = (payload.clone(), state.clone());
    let (reply, after) = shared::compute(move || {
        let mut state = before;
        (gallery(&payload, &mut state, &own, &ready), state)
    })
    .await?;
    *state = after;
    Ok(reply)
}

/// The copied text is the example in the preview of the list.
async fn sample(ctx: &ExtensionContext, payload: &Value) -> String {
    let wanted = shared::setting(payload, "layout") == "List" && shared::switched_on(payload, "showDetail", true);
    let text = if wanted { shared::clipboard_text(ctx).await.unwrap_or_default() } else { String::new() };
    shared::head(&text, 20_000).to_owned()
}

// ---------------------------------------------------------------- Calls

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let id = data.as_str().unwrap_or_default().to_owned();
    if state["screen"] == "form" {
        absorb(state, &payload["formValues"]);
    }
    match verb.as_str() {
        "add" => {
            let mut shortcut = draft(state);
            let content: &[&str] = match id.as_str() {
                steps::REPLACE => &["", ""],
                steps::CASE => &steps::CASES[..1],
                steps::CODER => &steps::CODERS[..1],
                steps::TRANSFORM => &steps::TRANSFORMS[..1],
                _ => &[""],
            };
            shortcut.steps.push(Step::new(&id, content));
            let (mut keys, next) = (keys(state), state["next"].as_u64().unwrap_or_default());
            keys.push(next);
            (state["draft"], state["keys"], state["next"]) = (json!(shortcut), json!(keys), json!(next + 1));
            Ok(form(command, payload, state))
        }
        "drop" => {
            let (mut shortcut, mut keys) = (draft(state), keys(state));
            let count = data.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(1);
            shortcut.steps.truncate(shortcut.steps.len().saturating_sub(count));
            keys.truncate(shortcut.steps.len());
            (state["draft"], state["keys"]) = (json!(shortcut), json!(keys));
            Ok(form(command, payload, state))
        }
        "run" => {
            let own = state.clone();
            let shortcut = shared::compute(move || checked(&own)).await??;
            run(ctx, payload, &shortcut.steps, data == true).await
        }
        "save" => {
            save(ctx, state).await?;
            if command == "shortcut-library" {
                let reply = show_library(ctx, payload, state).await?;
                return Ok(shared::with_notice(reply, "Shortcut saved", true));
            }
            edit(state, blank());
            Ok(shared::with_notice(form(command, payload, state), "Shortcut saved. Find it in the Shortcut Library.", true))
        }
        "use" => {
            let id = data[0].as_str().unwrap_or_default();
            let shortcut = Library::open(ctx).await?.find(id).ok_or("That shortcut no longer exists")?;
            let done = run(ctx, payload, &shortcut.steps, data[1] == true).await?;
            library::used(ctx, id).await?;
            Ok(done)
        }
        "create" => {
            edit(state, blank());
            Ok(form(command, payload, state))
        }
        "edit" => {
            let shortcut = Library::open(ctx).await?.find(&id).ok_or("That shortcut no longer exists")?;
            edit(state, shortcut);
            Ok(form(command, payload, state))
        }
        "remove" | "remove-all" => {
            let all = verb == "remove-all";
            let (title, message) = if all {
                ("Remove All Shortcuts".to_owned(), "All your own shortcuts will be deleted. The built-in ones stay.".to_owned())
            } else {
                let name = Library::open(ctx).await?.find(&id).ok_or("That shortcut no longer exists")?.name;
                ("Remove Shortcut".to_owned(), format!("\"{name}\" will be deleted."))
            };
            if !shared::confirm(ctx, &title, &message, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            library::remove(ctx, (!all).then_some(id)).await?;
            tray::refresh(ctx).await;
            show_library(ctx, payload, state).await
        }
        "reset" => {
            library::set(ctx, "uses", json!({})).await?;
            tray::refresh(ctx).await;
            let reply = show_library(ctx, payload, state).await?;
            Ok(shared::with_notice(reply, "The ranking starts anew", true))
        }
        "tag" => {
            state["tag"] = json!(ui::text(&payload["formValues"], "value"));
            if shared::switched_on(payload, "rememberTag", true) {
                library::set(ctx, "tag", state["tag"].clone()).await?;
            }
            show_library(ctx, payload, state).await
        }
        "settings" => shared::open_settings(ctx).await,
        "refresh" => {
            state["sample"] = json!(sample(ctx, payload).await);
            show_library(ctx, payload, state).await
        }
        _ if state["screen"] == "form" && verb.is_empty() => Ok(form(command, payload, state)),
        _ => show_library(ctx, payload, state).await,
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "shortcut-library-menu-bar" {
        return if op == RUN { tray::enable(ctx, &payload["preferences"]).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        RUN if command == "shortcut-library" => {
            *state = json!({"sample": sample(ctx, payload).await});
            show_library(ctx, payload, state).await
        }
        RUN => {
            *state = json!({});
            edit(state, blank());
            Ok(form(command, payload, state))
        }
        REFRESH if state["screen"] == "library" => {
            state["sample"] = json!(sample(ctx, payload).await);
            show_library(ctx, payload, state).await
        }
        ACTION => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}
