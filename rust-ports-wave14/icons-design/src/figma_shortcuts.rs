//! Figma Shortcuts: a searchable table of Figma's keyboard shortcuts for Mac and Windows.
use crate::shared::{self, Draw, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod table;

const SYSTEMS: [(&str, &str); 2] = [("mac", "macOS"), ("windows", "Windows")];

fn keys(mac: &str, windows: &str, system: &str) -> String {
    match (system, windows) {
        ("mac", _) => mac.into(),
        (_, "") => mac.replace("Cmd", "Ctrl"),
        (_, windows) => windows.into(),
    }
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let system = ui::text(shared::top(state), "system").to_owned();
    let mut sections = Vec::new();
    for (group, shortcuts) in table::GROUPS {
        let rows = shortcuts.iter().map(|(name, mac, windows)| {
            let keys = keys(mac, windows, &system);
            let actions =
                vec![view.action("Copy Shortcut", "copy", keys.as_str()), view.action("Copy Name", "copy", *name)];
            let mut row = ui::list_item(&format!("{group}/{name}"), name, "", Some(&keys), actions);
            row["props"]["keywords"] = json!([group, keys]);
            row
        });
        let rows: Vec<_> = rows.collect();
        let props = json!({"title": group, "subtitle": rows.len().to_string()});
        sections.push(ui::node("List.Section", props, rows));
    }
    let props = json!({
        "searchBarPlaceholder": "Search by name, group or keys",
        "searchBarAccessory": view.dropdown("Keyboard", &system, "system", SYSTEMS.into_iter()),
    });
    shared::finish(view, state, "Figma Shortcuts", ui::node("List", props, sections))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let chosen = ui::text(&payload["preferences"], "platform");
    let first = if matches!(chosen, "" | "mac") { "mac" } else { "windows" };
    match shared::step(ctx, op, payload, state, json!({"system": first})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, _) if verb == "system" => {
            let value = ui::text(&payload["formValues"], "value");
            if let Some((system, _)) = SYSTEMS.iter().find(|(id, _)| *id == value) {
                shared::set(state, "system", *system);
            }
        }
        Step::Act(..) | Step::Draw(_) => {}
    }
    Ok(Draw::default().reply(show(state), None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn windows_keys_follow_from_mac_keys_unless_they_differ() {
        assert_eq!(keys("Cmd+Shift+K", "", "mac"), "Cmd+Shift+K");
        assert_eq!(keys("Cmd+Shift+K", "", "windows"), "Ctrl+Shift+K");
        assert_eq!(keys("Cmd+Alt+]", "Ctrl+Shift+]", "windows"), "Ctrl+Shift+]");
    }

    #[test]
    fn every_entry_is_complete_and_unique() {
        let mut seen = HashSet::new();
        for (group, shortcuts) in table::GROUPS {
            for (name, mac, windows) in *shortcuts {
                assert!(seen.insert((group, name)), "{group}/{name} is listed twice");
                assert!(!mac.is_empty() && !keys(mac, windows, "windows").contains("Cmd"), "{name}");
            }
        }
        assert!(seen.len() > 150, "{}", seen.len());
    }
}
