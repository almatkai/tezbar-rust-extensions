//! Extract and Replace Text: saved regular expressions, run on the selection or the clipboard.
mod engine;

use crate::{
    js,
    shared::{self, fixed, setting, shortcut, with_notice},
};
use engine::{Entry, Item, CUT, DIRECT};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::BTreeMap};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "rules";
const SLOTS: u8 = 6;
const MOST_RULES: usize = 500;
const MOST_ITEMS: usize = 30;
const ORDERS: [(&str, &str); 3] = [("recent", "Recent"), ("alphabetical", "Alphabetical"), ("manual", "Manual")];
const KINDS: [(&str, &str); 2] = [(DIRECT, "Direct Replace"), (CUT, "Cut Paste")];
const GONE: &str = "That rule no longer exists";

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    entries: Vec<Entry>,
    /// Slot number to rule id.
    slots: BTreeMap<String, String>,
    order: String,
}

impl Saved {
    fn read(value: Value) -> Result<Self, String> {
        if value.is_null() {
            return Ok(Self::default());
        }
        serde_json::from_value(value).map_err(|_| "The saved rules cannot be read".into())
    }

    fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    fn slot_of(&self, id: &str) -> Option<&str> {
        self.slots.iter().find(|(_, entry)| *entry == id).map(|(slot, _)| slot.as_str())
    }

    fn sorted(&self) -> Vec<&Entry> {
        let mut entries: Vec<&Entry> = self.entries.iter().collect();
        match self.order.as_str() {
            "manual" => {}
            "alphabetical" => entries.sort_by_cached_key(|entry| entry.title.to_lowercase()),
            _ => entries.sort_by_key(|entry| Reverse(entry.last_used)),
        }
        entries
    }
}

async fn load(ctx: &ExtensionContext) -> Result<Saved, String> {
    Saved::read(sdk::read_store(ctx, STORE).await?)
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Saved) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let mut saved = Saved::read(store.clone())?;
        edit(&mut saved)?;
        *store = json!(saved);
        Ok(())
    })
    .await
    .map(|_| ())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "No random number is available")?;
    Ok(format!("{:016x}", u64::from_le_bytes(bytes)))
}

// ---------------------------------------------------------------- Running a rule

/// Tezbar is hidden already. Answers with what was done.
async fn perform(ctx: &ExtensionContext, entry: &Entry, copy: bool) -> Result<String, String> {
    let text = shared::selection_or_clipboard(ctx, true).await?;
    if text.is_empty() {
        return Err("There is no text. Select or copy some text and try again.".into());
    }
    let rule = entry.clone();
    let result = shared::compute(move || engine::apply(&text, &rule)).await?.map_err(|reason| format!("{}: {reason}", entry.title))?;
    let result = result.ok_or_else(|| format!("{}: nothing in the text matches", entry.title))?;
    if copy {
        shared::copy(ctx, &result).await?;
    } else {
        shared::paste(ctx, &result).await?;
    }
    let id = entry.id.clone();
    // The text is out already, so a date that cannot be saved is no failure.
    let _ = change(ctx, move |saved| {
        if let Some(entry) = saved.entries.iter_mut().find(|entry| entry.id == id) {
            entry.last_used = now();
        }
        Ok(())
    })
    .await;
    Ok(format!("{} with {}", if copy { "Copied" } else { "Pasted" }, entry.title))
}

async fn quick_slot(ctx: &ExtensionContext, slot: &str, payload: &Value) -> CoreResult {
    let saved = load(ctx).await?;
    let entry = saved.slots.get(slot).and_then(|id| saved.entry(id)).ok_or_else(|| {
        format!("Quick Slot {slot} is empty. Open Extract and Replace Text, choose a rule and then Assign to Quick Slot.")
    })?;
    shared::step_aside(ctx).await?;
    let done = perform(ctx, entry, setting(payload, "resultType") == "copy").await;
    Ok(sdk::no_view(&shared::back_on_error(ctx, done).await?))
}

// ---------------------------------------------------------------- Screens

fn row(view: &mut ui::View, saved: &Saved, entry: &Entry) -> Value {
    let id = entry.id.as_str();
    let mut ids = vec![view.action("Run and Paste", "run-paste", id), view.action("Run and Copy", "run-copy", id)];
    let mut add = |title: &str, verb: &str, modifiers: &[&str], key: &str| {
        ids.push(view.action(title, verb, id));
        shortcut(view, modifiers, key);
    };
    add("Assign to Quick Slot", "slots", &["cmd", "shift"], "s");
    add("Create New", "new", &["cmd"], "n");
    add("Edit", "edit", &["cmd"], "e");
    add("Duplicate", "duplicate", &["cmd"], "d");
    if saved.order == "manual" {
        add("Move Up", "up", &["cmd", "opt"], "arrowUp");
        add("Move Down", "down", &["cmd", "opt"], "arrowDown");
    }
    add("Delete", "delete", &["ctrl"], "x");
    let kind = if entry.kind == CUT { "Cut Paste" } else { "Direct Replace" };
    let note = saved.slot_of(id).map_or(kind.to_owned(), |slot| format!("Slot {slot} · {kind}"));
    ui::list_item(id, &shared::glimpse(&entry.title, 120), &shared::glimpse(&entry.description, 120), Some(&note), ids)
}

fn list(state: &mut Value, saved: &Saved) -> Value {
    state["screen"] = Value::Null;
    let mut view = ui::View::default();
    let rows: Vec<Value> = saved.sorted().into_iter().map(|entry| row(&mut view, saved, entry)).collect();
    let rows = if rows.is_empty() {
        let ids = [view.action("Create New", "new", Value::Null)];
        vec![ui::empty("List.EmptyView", "No rules yet", "Create one to replace or cut out text with regular expressions.", &ids)]
    } else {
        rows
    };
    let order = if saved.order.is_empty() { "recent" } else { &saved.order };
    let root = json!({"searchBarPlaceholder": "Search rules", "searchBarAccessory": view.dropdown("Order", order, "order", ORDERS.into_iter())});
    view.finish(state, "Extract and Replace Text", ui::node("List", root, rows))
}

fn slots(state: &mut Value, saved: &Saved, entry: &Entry) -> Value {
    state["screen"] = json!("slots");
    let mut view = ui::View::default();
    let mut rows = vec![];
    for slot in 1..=SLOTS {
        let now = saved.slots.get(&slot.to_string()).and_then(|id| saved.entry(id));
        let (action, subtitle) = match now {
            None => ("Assign", "Empty".to_owned()),
            Some(other) if other.id == entry.id => ("Clear This Slot", shared::glimpse(&other.title, 80)),
            Some(other) => ("Replace", shared::glimpse(&other.title, 80)),
        };
        let verb = if action == "Clear This Slot" { "clear-slot" } else { "assign" };
        let ids = vec![view.action(action, verb, json!([slot, entry.id])), view.action("Back to Rules", "back", Value::Null)];
        rows.push(ui::list_item(&format!("slot-{slot}"), &format!("Quick Slot {slot}"), &subtitle, None, ids));
    }
    let title = format!("Assign “{}”", shared::glimpse(&entry.title, 60));
    let root = json!({"backActionId": view.callback("back", Value::Null)});
    view.finish(state, "Assign to Quick Slot", ui::node("List", root, vec![ui::section(&title, rows)]))
}

fn draft(state: &Value) -> Entry {
    serde_json::from_value(state["draft"].clone()).unwrap_or_default()
}

/// `errors` holds a text for each field that is wrong.
fn form(state: &mut Value, errors: &Value) -> Value {
    state["screen"] = json!("form");
    let (draft, is_new) = (draft(state), state["editing"].is_null());
    let cut = draft.kind == CUT;
    let mut view = ui::View::default();
    let mut ids = vec![view.submit(if is_new { "Create Rule" } else { "Save Changes" }, "save", Value::Null)];
    ids.push(view.submit("Add Replacement Item", "add-item", Value::Null));
    shortcut(&mut view, &["cmd"], "n");
    if draft.regex_items.len() > 1 {
        ids.push(view.submit("Remove Last Item", "remove-item", Value::Null));
    }
    let mut fields = vec![];
    if is_new {
        let mut kind = shared::choices("type", "Type", &draft.kind, KINDS.into_iter());
        kind["props"]["actionId"] = json!(fixed(&mut view, "kind"));
        fields.push(kind);
    }
    fields.push(shared::field("Form.TextField", "title", "Title", &draft.title, "Collapse spaces"));
    fields.push(shared::field("Form.TextArea", "description", "Description", &draft.description, "What the rule is for"));
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    for (index, item) in draft.regex_items.iter().enumerate() {
        let id = |name: &str| format!("{name}-{index}");
        if draft.regex_items.len() > 1 {
            fields.push(shared::description("", &format!("Item {}", index + 1)));
        }
        if cut {
            fields.push(shared::field("Form.TextField", &id("key"), "Key", &item.key, "KEY, used in the output as {KEY}"));
        }
        let example = if cut { "title=\"(.*?)\"" } else { r"\s+" };
        fields.push(shared::field("Form.TextField", &id("regex"), "Regex", &item.regex, example));
        if !cut {
            fields.push(shared::field("Form.TextArea", &id("replacement"), "Replace with", &item.replacement, "Leave empty to delete the matches"));
            fields.push(shared::checkbox(&id("global"), "", "Global match", item.match_globally));
            fields.push(shared::checkbox(&id("multiline"), "", "Multiline", item.match_multiline));
            fields.push(shared::checkbox(&id("insensitive"), "", "Case insensitive", item.match_case_insensitive));
        }
    }
    let help = if cut {
        fields.push(shared::field("Form.TextArea", "output", "Output", &draft.output, "<b>{KEY}</b>"));
        "A key stands for the first group of the first match, or for the whole match without a group."
    } else {
        "$1 is a group and $& the whole match. \\n and \\t are a line break and a tab. \\U…\\E and \\L…\\E change to upper and lower case, \\u and \\l only the next letter."
    };
    fields.push(shared::description("", help));
    for field in &mut fields {
        if let Some(error) = field["props"]["id"].as_str().and_then(|id| errors[id].as_str()) {
            field["props"]["error"] = json!(error);
        }
    }
    let back = view.callback("back", Value::Null);
    let title = if is_new { "New Rule" } else { "Edit Rule" };
    view.finish(state, title, ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields))
}

/// Takes over what was typed. Fields that are not on the form keep their value.
fn merge(entry: &mut Entry, values: &Value) {
    let text = |id: &str, target: &mut String, most: usize| {
        if let Some(text) = values[id].as_str() {
            *target = ui::bounded(text, most);
        }
    };
    let flag = |id: String, target: &mut bool| *target = values[id].as_bool().unwrap_or(*target);
    text("type", &mut entry.kind, 40);
    text("title", &mut entry.title, 400);
    text("description", &mut entry.description, 4000);
    text("output", &mut entry.output, 100_000);
    for (index, item) in entry.regex_items.iter_mut().enumerate() {
        text(&format!("key-{index}"), &mut item.key, 200);
        text(&format!("regex-{index}"), &mut item.regex, 20_000);
        text(&format!("replacement-{index}"), &mut item.replacement, 100_000);
        flag(format!("global-{index}"), &mut item.match_globally);
        flag(format!("multiline-{index}"), &mut item.match_multiline);
        flag(format!("insensitive-{index}"), &mut item.match_case_insensitive);
        // The key may be typed as it looks in the output.
        item.key = item.key.trim().trim_start_matches('{').trim_end_matches('}').to_owned();
    }
}

/// What is wrong with each field; empty if the rule can be saved.
fn mistakes(entry: &Entry) -> serde_json::Map<String, Value> {
    const NEEDED: &str = "This field is required";
    let mut errors = serde_json::Map::new();
    let mut add = |id: String, reason: &str| errors.insert(id, json!(reason));
    if entry.title.trim().is_empty() {
        add("title".into(), NEEDED);
    }
    for (index, item) in entry.regex_items.iter().enumerate() {
        if item.regex.is_empty() {
            add(format!("regex-{index}"), NEEDED);
        } else if let Some(reason) = js::pattern_error(&item.regex) {
            add(format!("regex-{index}"), &reason);
        }
        if entry.kind != CUT {
            continue;
        }
        if item.key.is_empty() {
            add(format!("key-{index}"), NEEDED);
        } else if entry.regex_items[..index].iter().any(|other| other.key == item.key) {
            add(format!("key-{index}"), "Another item has this key already");
        }
    }
    if entry.kind == CUT && entry.output.trim().is_empty() {
        add("output".into(), NEEDED);
    }
    errors
}

async fn save(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut entry = draft(state);
    let checked = entry.clone();
    let errors = shared::compute(move || mistakes(&checked)).await?;
    if !errors.is_empty() {
        return Ok(with_notice(form(state, &Value::Object(errors)), "Some fields need a correction", false));
    }
    let editing = state["editing"].as_str().map(str::to_owned);
    entry.title = entry.title.trim().to_owned();
    if editing.is_none() {
        (entry.id, entry.last_used) = (new_id()?, now());
    }
    let title = entry.title.clone();
    let done = if editing.is_some() { "Saved" } else { "Created" };
    change(ctx, move |saved| {
        match editing {
            Some(id) => {
                let old = saved.entries.iter_mut().find(|old| old.id == id).ok_or(GONE)?;
                entry.last_used = old.last_used;
                *old = entry;
            }
            None if saved.entries.len() >= MOST_RULES => return Err("There are 500 rules already. Delete one first.".into()),
            None => saved.entries.push(entry),
        }
        Ok(())
    })
    .await?;
    Ok(with_notice(list(state, &load(ctx).await?), &format!("{done}: {}", shared::glimpse(&title, 80)), true))
}

// ---------------------------------------------------------------- Actions

async fn delete(ctx: &ExtensionContext, state: &mut Value, saved: &Saved, id: &str) -> CoreResult {
    let entry = saved.entry(id).ok_or(GONE)?;
    let message = format!("“{}” and its quick slots will be gone. This cannot be undone.", shared::glimpse(&entry.title, 80));
    if !shared::confirm(ctx, "Delete this rule?", &message, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    let id = entry.id.clone();
    change(ctx, move |saved| {
        saved.entries.retain(|entry| entry.id != id);
        saved.slots.retain(|_, entry| *entry != id);
        Ok(())
    })
    .await?;
    Ok(with_notice(list(state, &load(ctx).await?), "The rule was deleted", true))
}

async fn run(ctx: &ExtensionContext, state: &mut Value, entry: &Entry, copy: bool) -> CoreResult {
    shared::step_aside(ctx).await?;
    let done = perform(ctx, entry, copy).await;
    // After a paste the other app keeps the focus.
    if copy || done.is_err() {
        shared::come_back(ctx).await;
    }
    let done = done?;
    Ok(with_notice(list(state, &load(ctx).await?), &done, true))
}

async fn on_form(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str) -> CoreResult {
    let mut entry = draft(state);
    merge(&mut entry, &payload["formValues"]);
    match verb {
        "kind" => entry.kind = if payload["formValues"]["value"] == CUT { CUT } else { DIRECT }.into(),
        "add-item" if entry.regex_items.len() >= MOST_ITEMS => return Err("A rule can have at most 30 items".into()),
        "add-item" => entry.regex_items.push(Item::default()),
        "remove-item" if entry.regex_items.len() > 1 => {
            entry.regex_items.pop();
        }
        _ => {}
    }
    state["draft"] = json!(entry);
    if verb == "save" {
        return save(ctx, state).await;
    }
    Ok(form(state, &Value::Null))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    if matches!(verb, "kind" | "add-item" | "remove-item" | "save") {
        return on_form(ctx, payload, state, verb).await;
    }
    let saved = load(ctx).await?;
    let id = data.as_str().or_else(|| data[1].as_str()).unwrap_or_default();
    match verb {
        "new" => {
            state["editing"] = Value::Null;
            state["draft"] = json!(Entry { kind: DIRECT.into(), regex_items: vec![Item::default()], ..Default::default() });
            return Ok(form(state, &Value::Null));
        }
        "back" => return Ok(list(state, &saved)),
        "order" => {
            let order = ui::text(&payload["formValues"], "value").to_owned();
            if ORDERS.iter().any(|(known, _)| *known == order) {
                change(ctx, move |saved| {
                    saved.order = order;
                    Ok(())
                })
                .await?;
            }
            return Ok(list(state, &load(ctx).await?));
        }
        "delete" => return delete(ctx, state, &saved, id).await,
        _ => {}
    }
    let entry = saved.entry(id).ok_or(GONE)?;
    match verb {
        "run-paste" | "run-copy" => run(ctx, state, entry, verb == "run-copy").await,
        "slots" => Ok(slots(state, &saved, entry)),
        "edit" | "duplicate" => {
            let mut copy = entry.clone();
            state["editing"] = json!(id);
            if verb == "duplicate" {
                state["editing"] = Value::Null;
                copy.title.push_str(" (duplicated)");
            }
            state["draft"] = json!(copy);
            Ok(form(state, &Value::Null))
        }
        "assign" | "clear-slot" => {
            let slot = data[0].as_u64().filter(|slot| (1..=u64::from(SLOTS)).contains(slot)).ok_or("There are six quick slots")?.to_string();
            let (assign, id) = (verb == "assign", id.to_owned());
            let note = if assign { format!("Assigned to Quick Slot {slot}") } else { format!("Quick Slot {slot} is empty now") };
            change(ctx, move |saved| {
                if assign {
                    saved.slots.insert(slot, id);
                } else {
                    saved.slots.remove(&slot);
                }
                Ok(())
            })
            .await?;
            Ok(with_notice(list(state, &load(ctx).await?), &note, true))
        }
        "up" | "down" => {
            let (up, id) = (verb == "up", id.to_owned());
            change(ctx, move |saved| {
                let at = saved.entries.iter().position(|entry| entry.id == id).ok_or(GONE)?;
                let to = if up { at.checked_sub(1) } else { Some(at + 1).filter(|to| *to < saved.entries.len()) };
                if let Some(to) = to {
                    saved.entries.swap(at, to);
                }
                Ok(())
            })
            .await?;
            Ok(list(state, &load(ctx).await?))
        }
        _ => Ok(list(state, &saved)),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(slot) = command.strip_prefix("quick-slot-") {
        return if op == shared::RUN { quick_slot(ctx, slot, payload).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        shared::RUN => Ok(list(state, &load(ctx).await?)),
        shared::ACTION => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, payload, state, &verb, &data).await,
            None if state["screen"] == "form" => Ok(form(state, &Value::Null)),
            None => Ok(list(state, &load(ctx).await?)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_is_checked_before_it_is_saved() {
        let mut entry = Entry { kind: CUT.into(), regex_items: vec![Item::default(), Item::default()], ..Default::default() };
        let wrong = |entry: &Entry| mistakes(entry).keys().cloned().collect::<Vec<_>>();
        assert_eq!(wrong(&entry), ["title", "regex-0", "key-0", "regex-1", "key-1", "output"].map(String::from).into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>());
        merge(&mut entry, &json!({"title": "Имя", "key-0": " {A} ", "regex-0": "(", "key-1": "A", "regex-1": "b", "output": "{A}", "global-0": false}));
        assert_eq!((entry.regex_items[0].key.as_str(), entry.regex_items[0].match_globally), ("A", false));
        assert_eq!(wrong(&entry), ["key-1", "regex-0"]);
        merge(&mut entry, &json!({"regex-0": "a", "key-1": "B"}));
        assert!(mistakes(&entry).is_empty());
    }

    #[test]
    fn rules_are_sorted() {
        let entry = |title: &str, last_used| Entry { title: title.into(), last_used, ..Default::default() };
        let mut saved = Saved { entries: vec![entry("б", 2), entry("А", 3), entry("в", 0)], ..Default::default() };
        let titles = |saved: &Saved| saved.sorted().iter().map(|entry| entry.title.clone()).collect::<String>();
        assert_eq!(titles(&saved), "Абв");
        saved.order = "manual".into();
        assert_eq!(titles(&saved), "бАв");
        saved.order = "alphabetical".into();
        assert_eq!(titles(&saved), "Абв");
    }

    #[test]
    fn a_damaged_store_is_not_replaced() {
        assert!(Saved::read(Value::Null).is_ok() && Saved::read(json!({})).is_ok());
        assert!(Saved::read(json!({"entries": "x"})).is_err());
    }
}
