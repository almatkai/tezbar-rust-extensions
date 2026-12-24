use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn bounded(value: &str, max_bytes: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .scan(0usize, |used, c| {
            *used += c.len_utf8();
            (*used <= max_bytes).then_some(c)
        })
        .collect()
}

pub fn clean_line(value: &str, max_bytes: usize) -> String {
    bounded(value, max_bytes)
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub fn section(title: &str, rows: Vec<Value>) -> Value {
    node("List.Section", json!({"title": title}), rows)
}

pub fn empty(kind: &str, title: &str, description: &str, action_ids: &[String]) -> Value {
    node(
        kind,
        json!({"title": title, "description": description, "actionIds": action_ids}),
        vec![],
    )
}

pub fn list_item(
    id: &str,
    title: &str,
    subtitle: &str,
    accessory: Option<&str>,
    action_ids: Vec<String>,
) -> Value {
    let mut props = json!({
        "id": id,
        "title": title,
        "subtitle": subtitle,
        "actionIds": action_ids,
    });
    if let Some(acc) = accessory.filter(|s| !s.is_empty()) {
        props["accessories"] = json!([{"text": acc}]);
    }
    node("List.Item", props, vec![])
}

#[derive(Default)]
pub struct View {
    pub actions: Vec<Value>,
    pub routes: Map<String, Value>,
}

impl View {
    /// An id for a callback that is not listed as an action: `backActionId`, field `actionId`.
    pub fn callback(&mut self, verb: &str, data: impl Into<Value>) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "data": data.into()}));
        id
    }

    pub fn action(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        let id = self.callback(verb, data);
        self.actions
            .push(json!({"kind": "action", "id": id, "title": title}));
        id
    }

    /// The primary action of a Form. The app checks required fields before sending it.
    pub fn submit(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        let id = self.callback(verb, data);
        self.actions
            .push(json!({"kind": "submit-form", "id": id, "title": title}));
        id
    }

    pub fn dropdown<'a>(
        &mut self,
        tooltip: &str,
        selected: &str,
        verb: &str,
        options: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Value {
        let id = self.callback(verb, Value::Null);
        node(
            "List.Dropdown",
            json!({"tooltip": tooltip, "value": selected, "actionId": id}),
            options
                .map(|(value, title)| {
                    node(
                        "List.Dropdown.Item",
                        json!({"value": value, "title": title}),
                        vec![],
                    )
                })
                .collect(),
        )
    }

    pub fn link_actions(&mut self, open_label: &str, copy_label: &str, url: &str) -> Vec<String> {
        vec![
            self.action(open_label, "open", url),
            self.action(copy_label, "copy", url),
        ]
    }

    pub fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

pub fn checked(reply: Value, error: &str) -> CoreResult {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(error.into());
    }
    Ok(reply)
}

pub fn toast(title: &str, message: &str, success: bool) -> Value {
    let mut reply = sdk::unchanged();
    reply["effects"] = json!([{
        "kind": "toast",
        "style": if success { "success" } else { "failure" },
        "title": title,
        "message": message,
    }]);
    reply
}

pub fn hud(title: &str) -> Value {
    let mut reply = sdk::unchanged();
    reply["effects"] = json!([{"kind": "hud", "title": title}]);
    reply
}

pub async fn open_url(ctx: &ExtensionContext, target: &str) -> CoreResult {
    let safe = crate::web::safe_link(target).ok_or("That link cannot be opened")?;
    checked(
        sdk::open(ctx, &safe).await?,
        "Tezbar could not open the URL",
    )?;
    Ok(sdk::unchanged())
}

pub async fn copy_text(ctx: &ExtensionContext, text: &str, hud_title: &str) -> CoreResult {
    checked(
        sdk::copy(ctx, text).await?,
        "Tezbar could not write to clipboard",
    )?;
    Ok(hud(hud_title))
}

pub fn escape_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.'
            | '!' | '|' | '>' | '<' | '&' | '~' => {
                out.push('\\');
                out.push(ch);
            }
            c if c.is_control() && c != '\n' => {}
            c => out.push(c),
        }
    }
    out
}

/// The verb and data behind `payload.actionId`. An id from an older view is not an error:
/// answer `None` by rendering the current view again.
pub fn route(state: &Value, payload: &Value) -> Option<(String, Value)> {
    let route = state["actions"].get(payload["actionId"].as_str()?)?;
    Some((route["verb"].as_str()?.to_owned(), route["data"].clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_resolve_to_their_verb() {
        let mut view = View::default();
        let id = view.submit("Save", "save", json!({"n": 1}));
        let mut state = json!({});
        let reply = view.finish(&mut state, "T", node("Form", json!({}), vec![]));
        assert_eq!(reply["actions"][0]["kind"], "submit-form");
        assert_eq!(route(&state, &json!({"actionId": id})), Some(("save".into(), json!({"n": 1}))));
        assert_eq!(route(&state, &json!({"actionId": "stale"})), None);
    }

    #[test]
    fn markdown_is_escaped() {
        assert_eq!(escape_markdown("a*b[c]"), "a\\*b\\[c\\]");
    }
}