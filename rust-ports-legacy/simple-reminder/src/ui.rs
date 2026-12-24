use crate::model::{
    format_local_ts, format_relative_for_menubar, Reminder, ReminderStore, MAX_TRAY_ITEMS,
    RESOURCE_ID,
};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, CoreResult};

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn opt_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub fn list(
    placeholder: &str,
    query: &str,
    mut rows: Vec<Value>,
    empty_title: &str,
    empty_description: Option<&str>,
) -> Value {
    if rows.is_empty() {
        let mut props = json!({"title": empty_title});
        if let Some(desc) = empty_description {
            props["description"] = json!(desc);
        }
        rows.push(node("List.EmptyView", props, vec![]));
    }
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": placeholder,
        "filtering": false,
        "__hasServerSearch": true
    });
    node("List", props, rows)
}

pub fn row(
    id: &str,
    title: &str,
    subtitle: &str,
    actions: Vec<String>,
    icon: Option<Value>,
) -> Value {
    let mut props = json!({
        "id": id,
        "title": title,
        "subtitle": subtitle,
        "actionIds": actions
    });
    if let Some(icon) = icon {
        props["icon"] = icon;
    }
    node("List.Item", props, vec![])
}

pub fn section(title: &str, subtitle: &str, children: Vec<Value>) -> Value {
    node(
        "List.Section",
        json!({"title": title, "subtitle": subtitle}),
        children,
    )
}

pub fn field(kind: &str, id: &str, title: &str, default: Value, required: bool) -> Value {
    node(
        kind,
        json!({"id": id, "title": title, "label": title, "defaultValue": default, "required": required}),
        vec![],
    )
}

#[derive(Default)]
pub struct View {
    pub actions: Vec<Value>,
    pub routes: Map<String, Value>,
}

impl View {
    pub fn add(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "value": value}));
        self.actions
            .push(json!({"id": id, "title": title, "kind": kind}));
        id
    }

    pub fn action(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        self.add(title, "Action", verb, value.into())
    }

    pub fn submit(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        self.add(title, "submit-form", verb, value.into())
    }

    pub fn destructive(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        let id = self.action(title, verb, value);
        if let Some(a) = self.actions.last_mut() {
            a["style"] = json!("destructive");
        }
        id
    }

    pub fn shortcut(&mut self, key: &str, modifiers: &[&str]) {
        if let Some(a) = self.actions.last_mut() {
            a["shortcut"] = json!({"key": key, "modifiers": modifiers});
        }
    }

    pub fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    pub fn form(self, state: &mut Value, title: &str, fields: Vec<Value>) -> Value {
        let root = node("Form", json!({"navigationTitle": title}), fields);
        self.finish(state, title, root)
    }
}

pub fn render_reminders_list(state: &mut Value, store: &ReminderStore) -> CoreResult {
    let query = text(state, "query").to_owned();
    let mut view = View::default();

    let recurrent: Vec<&Reminder> = store
        .reminders
        .iter()
        .filter(|r| r.frequency.is_some())
        .collect();
    let other: Vec<&Reminder> = store
        .reminders
        .iter()
        .filter(|r| r.frequency.is_none())
        .collect();

    let make_row = |view: &mut View, r: &Reminder| -> Value {
        let mut actions = Vec::new();
        if !query.trim().is_empty() {
            actions.push(view.action("Set Reminder", "set-reminder", Value::Null));
        }
        if r.frequency.is_none() {
            for (freq, label) in [
                ("daily", "Set Recurrence: Daily"),
                ("weekly", "Set Recurrence: Weekly"),
                ("bi-weekly", "Set Recurrence: Bi-Weekly"),
                ("monthly", "Set Recurrence: Monthly"),
            ] {
                actions.push(view.action(
                    label,
                    "set-recurrence",
                    json!({"id": r.id, "frequency": freq}),
                ));
            }
        }
        actions.push(view.action("Copy to Clipboard", "copy-topic", &r.topic[..]));
        view.shortcut("c", &["cmd", "shift"]);
        actions.push(view.action("Add Reminder Form", "open-form", Value::Null));
        actions.push(view.destructive("Delete Reminder", "delete-reminder", &r.id[..]));
        view.shortcut("backspace", &["cmd", "shift"]);
        let sub = match &r.frequency {
            Some(freq) => format!(
                "set to {} (happening {})",
                format_local_ts(r.timestamp_ms),
                freq.label()
            ),
            None => format!("set to {}", format_local_ts(r.timestamp_ms)),
        };
        let icon = Some(json!(if r.frequency.is_some() {
            "resources/repeat.png"
        } else {
            "resources/bell.png"
        }));
        row(&r.id, &r.topic, &sub, actions, icon)
    };

    let mut sections = Vec::new();
    if !recurrent.is_empty() {
        let rows = recurrent.iter().map(|r| make_row(&mut view, r)).collect();
        sections.push(section("Recurrent reminders", "", rows));
    }
    if !other.is_empty() {
        let rows = other.iter().map(|r| make_row(&mut view, r)).collect();
        sections.push(section("Other reminders", "", rows));
    }

    if sections.is_empty() {
        view.action("Set Reminder", "set-reminder", Value::Null);
        view.action("Add Reminder Form", "open-form", Value::Null);
    }

    let root = list(
        "remind me to speak with Joana tomorrow at 1pm",
        &query,
        sections,
        "No reminders yet",
        Some("To set a reminder, simply type what you want and when you want it and hit enter!"),
    );
    Ok(view.finish(state, "Simple Reminder", root))
}

pub fn render_add_form(state: &mut Value) -> CoreResult {
    let mut view = View::default();
    view.submit("Create Reminder", "submit-form", Value::Null);
    view.action("Back to Reminders", "back-list", Value::Null);
    let mut input = field(
        "Form.TextField",
        "reminderText",
        "Reminder",
        json!(text(state, "query")),
        true,
    );
    input["props"]["placeholder"] = json!("remind me to call Jane tomorrow at 6pm");
    Ok(view.form(state, "Add Reminder", vec![input]))
}

/// Builds a flattened `host.tray.set` payload compatible with native `muda::Menu`
/// (section headers without nested `items`, explicit separator titles, <= 128 items).
pub fn build_tray_payload(store: &ReminderStore, now_ms: i64) -> Value {
    let title = match store.reminders.iter().find(|r| r.timestamp_ms > now_ms) {
        Some(next) => {
            let short = if next.topic.chars().count() > 30 {
                format!("{}...", next.topic.chars().take(30).collect::<String>())
            } else {
                next.topic.clone()
            };
            format!(
                "{short} {}",
                format_relative_for_menubar(next.timestamp_ms, now_ms)
            )
        }
        None => "No reminders set".into(),
    };

    let mut items = Vec::new();
    if !store.reminders.is_empty() {
        let recurrent: Vec<&Reminder> = store
            .reminders
            .iter()
            .filter(|r| r.frequency.is_some())
            .collect();
        let other: Vec<&Reminder> = store
            .reminders
            .iter()
            .filter(|r| r.frequency.is_none())
            .collect();

        // Reserve slots for section headers, separators, "Add a reminder", and "Hide Menu Bar".
        let mut overhead = 3usize; // sep-add + add + hide-menubar
        if !recurrent.is_empty() {
            overhead += 1; // sec-recurrent
        }
        if !other.is_empty() {
            overhead += 1; // sec-other
        }
        if !recurrent.is_empty() && !other.is_empty() {
            overhead += 1; // sep-sections
        }
        let mut remaining_budget = MAX_TRAY_ITEMS.saturating_sub(overhead);

        if !recurrent.is_empty() {
            items.push(json!({
                "id": "sec-recurrent",
                "kind": "section",
                "title": "Recurrent reminders"
            }));
            for r in recurrent.into_iter().take(remaining_budget) {
                remaining_budget = remaining_budget.saturating_sub(1);
                items.push(json!({
                    "id": format!("copy-{}", r.id),
                    "title": format!(
                        "{} ({}, {})",
                        r.topic,
                        format_local_ts(r.timestamp_ms),
                        r.frequency.as_ref().map(crate::model::Frequency::label).unwrap_or("")
                    )
                }));
            }
        }
        if !other.is_empty() && remaining_budget > 0 {
            if !items.is_empty() {
                items.push(json!({
                    "id": "sep-sections",
                    "kind": "separator",
                    "title": "-"
                }));
            }
            items.push(json!({
                "id": "sec-other",
                "kind": "section",
                "title": "Other reminders"
            }));
            for r in other.into_iter().take(remaining_budget) {
                items.push(json!({
                    "id": format!("copy-{}", r.id),
                    "title": format!("{} ({})", r.topic, format_local_ts(r.timestamp_ms))
                }));
            }
        }
        items.push(json!({
            "id": "sep-add",
            "kind": "separator",
            "title": "-"
        }));
    }

    items.push(json!({
        "id": "add",
        "title": "Add a reminder",
        "commandName": "index"
    }));
    items.push(json!({
        "id": "hide-menubar",
        "title": "Hide Reminder Menu Bar"
    }));

    json!({
        "resourceId": RESOURCE_ID,
        "title": title,
        "tooltip": "Simple Reminder",
        "icon": "resources/menu-bar-logo.png",
        "items": items
    })
}
