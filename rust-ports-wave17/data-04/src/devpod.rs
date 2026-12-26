//! Shows, starts, stops and deletes the workspaces of the DevPod program.
mod program;

use crate::{
    kit::{self, array, fact, given, text, ticked, App, After, Fault, Page, Row, View},
    shell,
};
use program::Output;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const HOMEPAGE: (&str, &str) = ("Open DevPod Website", "https://devpod.sh/docs/getting-started/install");
/// Starting can download an image. The command itself may take five minutes.
const START_SECONDS: u64 = 270;
const EXAMPLES: [&str; 8] = ["java", "python", "go", "cpp", "php", "dotnet", "node", "rust"];
const IMAGES: [&str; 18] = [
    "anaconda", "base-alpine", "base-debian", "base-ubuntu", "cpp", "dotnet", "go", "java-8", "java", "javascript-node", "jekyll", "miniconda", "php", "python", "ruby",
    "rust", "typescript-node", "universal",
];

/// The public images of Microsoft and the Dev Containers project: address and name.
fn images() -> impl Iterator<Item = (String, String)> {
    let examples = EXAMPLES.iter().map(|name| (format!("https://github.com/microsoft/vscode-remote-try-{name}"), format!("vscode-remote-try-{name}")));
    examples.chain(IMAGES.iter().map(|name| (format!("https://github.com/devcontainers/images/tree/main/src/{name}"), (*name).to_owned())))
}

/// What DevPod said about a failure: the last lines that are not empty.
fn reason(output: &Output) -> String {
    let said = if output.notes.trim().is_empty() { &output.text } else { &output.notes };
    let lines: Vec<&str> = said.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let words = ui::clean_line(&lines[lines.len().saturating_sub(3)..].join(" "), 500);
    if words.is_empty() { "DevPod reported a failure without a reason".into() } else { words }
}

fn setup() -> Fault {
    Fault::setup("DevPod Not Found", "Enter the full path of the DevPod program in the settings.", Some(HOMEPAGE))
}

async fn devpod(screen: &Value, args: &[&str], seconds: u64) -> Result<Output, Fault> {
    let program = program::find(text(screen, "program")).ok_or_else(setup)?;
    Ok(program::run(&program, args, seconds).await?)
}

/// Provider options can hold access keys of a cloud. Their names tell.
fn without_secrets(workspace: &Value) -> Value {
    match workspace {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| {
                let secret = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "KEY", "CREDENTIAL"].iter().any(|word| name.to_uppercase().contains(word));
                let empty = value.is_null() || value == "" || value["value"] == "";
                (name.clone(), if secret && !empty { json!("•••") } else { without_secrets(value) })
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(list) => list.iter().map(without_secrets).collect(),
        _ => workspace.clone(),
    }
}

/// An id of DevPod can never be read as an option of the program.
fn usable(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('-') && id.len() < 200 && !id.chars().any(char::is_control)
}

struct DevPod;

impl DevPod {
    async fn workspaces(screen: &mut Value) -> Result<(), Fault> {
        let output = devpod(screen, &["ls", "--output", "json"], 30).await?;
        if !output.ok {
            return Err(Fault::titled("DevPod Reported a Problem", reason(&output)));
        }
        let list: Value = serde_json::from_str(output.text.trim()).map_err(|_| Fault::titled("Unreadable Answer", "DevPod did not list its workspaces as JSON. A newer version may help."))?;
        let program = program::find(text(screen, "program")).ok_or_else(setup)?;
        let ids: Vec<(Value, PathBuf)> = array(&list).iter().filter(|w| usable(text(w, "id"))).take(kit::ROWS).map(|w| (without_secrets(w), program.clone())).collect();
        let rows = kit::fan_out(ids, 6, |(workspace, program)| async move {
            let status = program::run(&program, &["status", text(&workspace, "id"), "--output", "json"], 20).await.ok().filter(|output| output.ok);
            let status = status.and_then(|output| serde_json::from_str::<Value>(output.text.trim()).ok()).filter(Value::is_object);
            json!({"workspace": workspace, "status": status})
        })
        .await;
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn row(row: &Value, program: &Value, view: &mut View, shared: &[String]) -> Value {
        let (workspace, status) = (&row["workspace"], &row["status"]);
        let id = text(workspace, "id");
        let state = text(status, "state");
        let provider = Some(text(status, "provider")).filter(|name| !name.is_empty()).unwrap_or_else(|| text(&workspace["provider"], "name"));
        let details = view.action("View Details", "push", json!({"kind": "details", "program": program, "row": row}));
        let mut actions = vec![];
        let start = |view: &mut View| {
            let action = view.action("Start", "start", id);
            kit::key(view, &["cmd", "shift"], "s");
            action
        };
        let (subtitle, icon) = match state {
            "Running" => {
                actions.push(details);
                actions.push(view.action("Stop", "stop", id));
                kit::key(view, &["cmd", "shift"], "s");
                ("Status: Running".to_owned(), kit::icon("bolt", "green"))
            }
            "" => {
                actions.extend([start(view), details]);
                ("The status is not known. Start the workspace to connect to it.".to_owned(), kit::icon("question", "purple"))
            }
            other => {
                actions.push(details);
                if other == "Stopped" {
                    actions.push(start(view));
                }
                (format!("Status: {other}"), if other == "Stopped" { kit::icon("stop", "red") } else { kit::icon("question", "purple") })
            }
        };
        actions.push(kit::danger(view, "Delete", "delete", id));
        kit::key(view, &["cmd", "shift"], "d");
        actions.extend_from_slice(shared);
        let accessories = if provider.is_empty() { vec![] } else { vec![kit::note(format!("Provider: {provider}"))] };
        Row { id, title: id, subtitle: &subtitle, icon, accessories, actions }.build()
    }

    fn details(screen: &Value, view: &mut View) -> Page {
        let (workspace, status) = (&screen["row"]["workspace"], &screen["row"]["status"]);
        let raw = |value: &Value| kit::fenced(&serde_json::to_string_pretty(value).unwrap_or_default());
        let mut markdown = format!("### Workspace Data\n\n{}", raw(workspace));
        if status.is_object() {
            markdown += &format!("\n\n### Status Data\n\n{}", raw(status));
        }
        let logs = text(screen, "logs");
        let problem = text(screen, "problem");
        markdown += &if !problem.is_empty() {
            format!("\n\n### Logs\n\n{}", ui::escape_markdown(problem))
        } else if logs.trim().is_empty() {
            "\n\n### Logs\n\nThere are no logs.".into()
        } else {
            format!("\n\n### Logs\n\n{}", kit::fenced(logs))
        };
        let facts = vec![
            fact("State", if status.is_object() { text(status, "state") } else { "Unknown" }),
            fact("Provider", text(&workspace["provider"], "name")),
            fact("IDE", text(&workspace["ide"], "name")),
            fact("Source", ["gitRepository", "localFolder", "image"].map(|kind| text(&workspace["source"], kind)).into_iter().find(|source| !source.is_empty()).unwrap_or_default()),
            fact("Last Used", kit::ago(text(workspace, "lastUsed"))),
            fact("Created", kit::ago(text(workspace, "creationTimestamp"))),
        ];
        let reload = view.action("Reload Details", "refresh", Value::Null);
        kit::key(view, &["cmd"], "r");
        Page::new(text(workspace, "id"), kit::detail(&markdown, facts, vec![reload]))
    }

    fn create(screen: &Value, view: &mut View) -> Page {
        let options: Vec<Value> = images().map(|(address, name)| json!([address, name])).collect();
        let fields = vec![
            kit::describe("", "Enter the address of a repository or image, or the path of a folder on this computer."),
            kit::field("TextField", "image-path", "Image Path", screen, json!(""), json!({"placeholder": "Address or path"})),
            kit::field("Checkbox", "use-third-party-image", "", screen, json!(false), json!({"label": "Use the third party image below instead"})),
            kit::field("Dropdown", "third-party-images", "Third Party Images", screen, json!(null), json!({"options": options})),
        ];
        let submit = view.submit("Create Workspace", "command", Value::Null);
        Page::new("Create Workspace", kit::form(fields, vec![submit]))
    }
}

impl App for DevPod {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "list", "server": true, "local": true, "program": text(&payload["preferences"], "devPodPath")})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "list" => Self::workspaces(screen).await,
            "details" => {
                let id = text(&screen["row"]["workspace"], "id").to_owned();
                (screen["logs"], screen["problem"]) = (Value::Null, Value::Null);
                match devpod(screen, &["logs", "--debug", &id], 45).await {
                    Ok(output) if output.ok => {
                        // DevPod writes its logs to either output.
                        let logs = [output.text, output.notes].join("\n");
                        let from = logs.char_indices().rev().nth(60_000).map_or(0, |(at, _)| at);
                        screen["logs"] = json!(logs[from..].trim());
                    }
                    Ok(output) => screen["problem"] = json!(format!("The logs could not be read. {}", reason(&output))),
                    Err(fault) => screen["problem"] = json!(format!("The logs could not be read. {}", fault.message)),
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "details" => Self::details(screen, view),
            "create" => Self::create(screen, view),
            "command" => {
                let command = text(screen, "command");
                let markdown = format!("### Create the Workspace\n\nRun this command in {}:\n\n{}", shell::NAME, kit::fenced(command));
                Page::new("Create Workspace", kit::detail(&markdown, vec![], vec![kit::copy(view, "Copy Command to Clipboard", command, "Copied the command")]))
            }
            _ => {
                let create = view.action("Create New Workspace", "push", json!({"kind": "create"}));
                kit::key(view, &["cmd"], "n");
                let reload = view.action("Reload List", "refresh", Value::Null);
                kit::key(view, &["cmd"], "r");
                let shared = [create, reload];
                let (rows, _) = kit::window(screen, array(&screen["rows"]).iter(), |row| text(&row["workspace"], "id").to_owned());
                let mut children: Vec<Value> = rows.into_iter().map(|row| Self::row(row, &screen["program"], view, &shared)).collect();
                if children.is_empty() {
                    children.push(kit::nothing(screen, "No Workspaces", "Create a workspace with DevPod, then reload the list.", &shared));
                }
                Page::new("DevPod Workspaces", kit::searchable(screen, "Search workspaces", false, children))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "command" {
            let source = if ticked(payload, "use-third-party-image") { given(payload, "third-party-images") } else { given(payload, "image-path") };
            if source.is_empty() || source.starts_with('-') || !shell::can_quote(source) {
                return Err(kit::invalid(screen, payload, &[("image-path", "Enter an address or a path".into())]));
            }
            kit::typed(screen, payload);
            return Ok(After::Push(json!({"kind": "command", "command": format!("devpod up {}", shell::quote(source))})));
        }
        let id = data.as_str().unwrap_or_default();
        let question = match verb {
            "stop" => Some(("Stop", "Programs that run in it are ended.")),
            "delete" => Some(("Delete", "Everything in the workspace that is not saved elsewhere is lost.")),
            _ => None,
        };
        if let Some((button, message)) = question {
            if !kit::confirm(ctx, &format!("{button} the workspace {id}?"), message, button).await? {
                return Ok(After::Stay);
            }
        }
        let (args, seconds, title, done) = match verb {
            "start" => (["up", id], START_SECONDS, "Not Started", "Workspace started"),
            "stop" => (["stop", id], 150, "Not Stopped", "Workspace stopped"),
            _ => (["delete", id], 150, "Not Deleted", "Workspace deleted"),
        };
        let failed = |message: String| Fault::titled(title, message);
        let output = match devpod(screen, &args, seconds).await {
            Err(fault) if fault.settings => return Err(fault),
            Err(fault) => return Err(failed(format!("{}. Reload the list to see the state of the workspace.", fault.message))),
            Ok(output) => output,
        };
        if !output.ok {
            return Err(failed(reason(&output)));
        }
        kit::changed(done, "")
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&DevPod, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_of_a_provider_are_not_shown() {
        let workspace = json!({"id": "a", "provider": {"options": {"AWS_SECRET_ACCESS_KEY": {"value": "s3cret"}, "DOCKER_PATH": {"value": "docker"}, "API_TOKEN": {"value": ""}}}, "list": [{"password": "s3cret"}]});
        let shown = without_secrets(&workspace).to_string();
        assert!(!shown.contains("s3cret") && shown.contains("docker") && shown.contains("\"API_TOKEN\":{\"value\":\"\"}"), "{shown}");
    }

    #[test]
    fn a_failure_is_told_in_its_last_lines() {
        let output = |text: &str, notes: &str| Output { ok: false, text: text.into(), notes: notes.into() };
        assert_eq!(reason(&output("x", "one\n\ntwo\nthree\n four \n")), "two three four");
        assert_eq!(reason(&output("only this", " \n")), "only this");
        assert!(reason(&output("", "")).contains("without a reason"));
        assert!(usable("my-app") && !usable("--all") && !usable("") && !usable("a\nb"));
        assert_eq!(images().count(), 26);
    }
}
