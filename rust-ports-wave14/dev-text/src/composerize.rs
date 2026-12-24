//! Composerize: `docker run` commands to a Compose file and back.
mod shell;
mod to_compose;
mod to_docker;

use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LIMIT: usize = 256 * 1024;

struct Words {
    title: &'static str,
    label: &'static str,
    placeholder: &'static str,
    language: &'static str,
}

fn words(command: &str) -> Words {
    if command == "compose-to-docker" {
        Words {
            title: "Compose to Docker",
            label: "Compose File",
            placeholder: "services:\n  web:\n    image: nginx\n    ports:\n      - \"80:80\"",
            language: "sh",
        }
    } else {
        Words {
            title: "Docker to Compose",
            label: "Docker Command",
            placeholder: "docker run -d -p 80:80 --name web nginx",
            language: "yaml",
        }
    }
}

fn form(command: &str, state: &mut Value, error: Option<&str>) -> Value {
    let words = words(command);
    let mut view = View::default();
    let convert = view.submit("Convert", "convert", Value::Null);
    let mut field = json!({"id": "command", "title": words.label, "placeholder": words.placeholder, "value": ui::text(state, "text")});
    if let Some(error) = error {
        field["error"] = json!(error);
    }
    let note = json!({"title": "", "text": "Press Ctrl+Enter to convert. Nothing is run."});
    let fields = vec![ui::node("Form.TextArea", field, vec![]), ui::node("Form.Description", note, vec![])];
    let root = ui::node("Form", json!({"navigationTitle": words.title, "actionIds": [convert]}), fields);
    shared::finish(view, state, words.title, root)
}

fn result(command: &str, state: &mut Value, text: &str, notes: &[String]) -> Value {
    let words = words(command);
    let mut view = View::default();
    let back = view.action("Edit Input", "back", Value::Null);
    let actions = [view.action("Copy to Clipboard", "copy", text), view.action("Paste", "paste", text), back.clone()];
    let mut markdown = shared::fence(&shared::short(text, 500_000), words.language);
    if !notes.is_empty() {
        let line = |note: &String| format!("- {}", ui::escape_markdown(note));
        markdown.push_str(&format!("\n\n**Check by hand**\n\n{}", notes.iter().map(line).collect::<Vec<_>>().join("\n")));
    }
    let root = ui::node("Detail", json!({"navigationTitle": words.title, "markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    shared::finish(view, state, words.title, root)
}

async fn convert(command: &str, text: String) -> Result<(String, Vec<String>), String> {
    if text.trim().is_empty() {
        return Err(if command == "compose-to-docker" { "Enter a Compose file" } else { "Enter a docker run command" }.into());
    }
    if text.len() > LIMIT {
        return Err("This text is longer than 256 KB".into());
    }
    let reverse = command == "compose-to-docker";
    let work = move || if reverse { to_docker::convert(&text) } else { to_compose::convert(&text).map(|yaml| (yaml, vec![])) };
    tokio::task::spawn_blocking(work).await.map_err(|_| "This text could not be converted")?
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"text": ""});
            return Ok(form(command, state, None));
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "paste" => shared::paste(ctx, text).await,
        "convert" => {
            let typed = ui::text(&payload["formValues"], "command").to_owned();
            state["text"] = json!(typed);
            Ok(match convert(command, typed).await {
                Ok((text, notes)) => result(command, state, &text, &notes),
                Err(error) => form(command, state, Some(&error)),
            })
        }
        _ => Ok(form(command, state, None)),
    }
}
