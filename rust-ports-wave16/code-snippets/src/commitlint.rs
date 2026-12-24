//! CommitLint: a form that puts a commit message together.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TYPES: &[(&str, &str)] = &[
    ("build", "build: build system or dependencies"),
    ("ci", "ci: pipelines and their scripts"),
    ("docs", "docs: documentation"),
    ("feat", "feat: a new feature"),
    ("fix", "fix: a bug fix"),
    ("perf", "perf: faster code"),
    ("refactor", "refactor: restructured code, same behavior"),
    ("revert", "revert: undo an earlier commit"),
    ("style", "style: formatting only"),
    ("test", "test: new or changed tests"),
];
const FIELDS: [&str; 5] = ["type", "scope", "subject", "body", "footer"];

fn message(values: &Value) -> Result<String, String> {
    let line = |id| ui::text(values, id).split_whitespace().collect::<Vec<_>>().join(" ");
    let (scope, subject) = (line("scope"), line("subject"));
    if subject.is_empty() {
        return Err("Describe the change".into());
    }
    let mut out = ui::text(values, "type").to_owned();
    if !scope.is_empty() {
        out.push_str(&format!("({scope})"));
    }
    out.push_str(&format!(": {subject}"));
    for part in ["body", "footer"].map(|id| ui::text(values, id).trim()) {
        if !part.is_empty() {
            out.push_str(&format!("\n\n{part}"));
        }
    }
    Ok(out)
}

fn form(state: &mut Value, error: Option<&str>) -> Value {
    let values = state["values"].clone();
    let mut view = View::default();
    let copy = view.submit("Copy to Clipboard", "copy", Value::Null);
    let field = |kind: &str, id: &str, title: &str, hint: &str| {
        let rows = if id == "type" { shared::options("Form.Dropdown.Item", TYPES) } else { vec![] };
        ui::node(kind, json!({"id": id, "title": title, "placeholder": hint, "value": values[id]}), rows)
    };
    let mut subject = field("Form.TextField", "subject", "Subject", "What the commit changes");
    if let Some(error) = error {
        subject["props"]["error"] = json!(error);
    }
    let fields = vec![
        field("Form.Dropdown", "type", "Type", ""),
        field("Form.TextField", "scope", "Scope", "Part of the code (optional)"),
        subject,
        field("Form.TextArea", "body", "Body", "Why and how (optional)"),
        field("Form.TextField", "footer", "Footer", "Breaking changes, issue numbers (optional)"),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Commit Message", "actionIds": [copy]}), fields);
    shared::finish(view, state, "Commit Message", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"values": {"type": "feat", "scope": "", "subject": "", "body": "", "footer": ""}});
            Ok(form(state, None))
        }
        "extension:invoke-action" => {
            let known = ui::route(state, payload).is_some();
            shared::keep_values(state, &payload["formValues"], &FIELDS);
            match message(&state["values"]) {
                Ok(text) if known => ui::copy_text(ctx, &text, "Copied to the clipboard").await,
                Err(error) if known => Ok(form(state, Some(&error))),
                _ => Ok(form(state, None)),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_parts_are_left_out() {
        let full = json!({"type": "fix", "scope": "ядро", "subject": " a\nb 👋 ", "body": "why\nhow\n", "footer": "Refs: #1"});
        assert_eq!(message(&full).unwrap(), "fix(ядро): a b 👋\n\nwhy\nhow\n\nRefs: #1");
        assert_eq!(message(&json!({"type": "docs", "subject": "x", "body": " "})).unwrap(), "docs: x");
        assert!(message(&json!({"type": "docs", "subject": " "})).is_err());
    }
}
