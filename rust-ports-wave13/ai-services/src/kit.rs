//! Small helpers shared by the five extensions of this lane.
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Action ids that stay the same when a view is rendered again. A streaming answer replaces
/// the view several times a second, and a click on "Stop" must still find its target.
fn stable(verb: &str, data: &Value) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    verb.hash(&mut hasher);
    data.to_string().hash(&mut hasher);
    format!("{verb}-{:016x}", hasher.finish())
}

pub trait Panel {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String;
    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String;
    fn shortcut(&mut self, id: &str, key: &str, shift: bool);

    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("action", title, verb, data.into())
    }

    /// An action that sends the current form values.
    fn send(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("submit-form", title, verb, data.into())
    }
}

impl Panel for View {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String {
        let data = data.into();
        let id = stable(verb, &data);
        self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        id
    }

    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String {
        let id = stable(verb, &data);
        if !self.routes.contains_key(&id) {
            self.actions.push(json!({"kind": kind, "id": id, "title": title}));
            self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        }
        id
    }

    fn shortcut(&mut self, id: &str, key: &str, shift: bool) {
        let mut modifiers = vec![if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }];
        if shift {
            modifiers.push("shift");
        }
        if let Some(action) = self.actions.iter_mut().find(|a| a["id"] == id) {
            action["shortcut"] = json!({"modifiers": modifiers, "key": key});
        }
    }
}

/// A search-bar dropdown with sections of `(value, title)`.
pub fn dropdown(
    view: &mut View,
    tooltip: &str,
    selected: &str,
    verb: &str,
    sections: &[(&str, Vec<(String, String)>)],
) -> Value {
    let id = view.hook(verb, Value::Null);
    let groups = sections
        .iter()
        .map(|(title, options)| {
            let items = options
                .iter()
                .map(|(value, title)| {
                    ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![])
                })
                .collect();
            ui::node("List.Dropdown.Section", json!({"title": title}), items)
        })
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": id}), groups)
}

pub fn show(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A full-screen message, for example a failure with a way out.
pub fn message(view: View, state: &mut Value, title: &str, body: &str, actions: Vec<String>) -> Value {
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    show(view, state, title, root)
}

/// The screen for a missing or rejected API key.
pub fn key_needed(state: &mut Value, title: &str, body: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "refresh", Value::Null)];
    message(view, state, title, body, actions)
}

/// A line in the status bar; the current view stays.
///
/// `ui::hud` and `ui::toast` answer with the mode "unchanged", whose effects Tezbar beta.35
/// does not display. A "no-view" answer inside an open session is displayed.
pub fn notice(text: &str) -> Value {
    sdk::no_view(text)
}

/// Adds a status-bar line to a view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    reply
}

pub async fn copy(ctx: &ExtensionContext, text: &str, done: &str) -> CoreResult {
    ui::copy_text(ctx, text, done).await?;
    Ok(notice(done))
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, body: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": body,
        "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Cuts at a character boundary and marks the cut.
pub fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let end = (0..=bytes).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// A code block that text containing backticks cannot close.
pub fn fenced(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{text}\n{fence}")
}

/// The text of a form field, or of a dropdown callback with the name `value`.
pub fn field<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["formValues"], name)
}

pub fn argument(payload: &Value, name: &str) -> String {
    ui::text(&payload["argumentValues"], name).trim().to_owned()
}

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_a_new_render_and_never_repeat() {
        let render = || {
            let mut view = View::default();
            let first = view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 8);
            assert_eq!(view.actions.len(), 2);
            first
        };
        assert_eq!(render(), render());
    }

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(clip("Привет", 5), "Пр…");
        assert_eq!(clip("👋👋", 3), "…");
        assert_eq!(clip("", 0), "");
    }

    #[test]
    fn a_fence_is_longer_than_any_run_inside() {
        assert!(fenced("a ```` b").starts_with("`````\n"));
        assert!(fenced("plain").starts_with("```\n"));
    }
}