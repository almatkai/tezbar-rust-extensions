//! Hephaestus: turns JSON into Swift, Objective-C or TypeScript types, and formats JSON.
mod literal;
mod models;

use crate::kit::{self, After, App, Fault, View};
use models::Language;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Longer documents would not fit into what an extension may show.
const LONGEST: usize = 512 * 1024;
const SHOWN: usize = 300_000;

struct Tools;

fn title(command: &str) -> &'static str {
    match command {
        "json2Swift" => "JSON to Swift",
        "json2ObjectiveC" => "JSON to Objective-C",
        "json2Typescript" => "JSON to TypeScript",
        _ => "JSON Format",
    }
}

/// The result and the language it is written in.
fn convert(command: &str, input: &str, fields: &Value) -> Result<(String, &'static str), String> {
    if command == "jsonFormat" {
        return Ok((literal::format(input)?, "json"));
    }
    let field = |name: &str| ui::clean_line(kit::text(fields, name), 200);
    let node = literal::parse(input, false)?;
    let (language, fence) = match command {
        "json2Swift" => (Language::Swift { class: kit::text(fields, "option") == "Class" }, "swift"),
        "json2ObjectiveC" => (Language::ObjectiveC { prefix: field("prefix") }, "objectivec"),
        _ => (Language::TypeScript, "typescript"),
    };
    Ok((models::render(&node, &field("name"), &language), fence))
}

impl App for Tools {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": "form", "command": command})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["command"] == "json2Swift" {
            screen["option"] = json!(if kit::saved(ctx, "option").await == "Class" { "Class" } else { "Struct" });
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "result" {
            let text = kit::text(screen, "text");
            let mut markdown = kit::fenced(kit::text(screen, "language"), &ui::bounded(text, SHOWN));
            if text.len() > SHOWN {
                markdown.push_str("\n\n*Only the beginning is shown. Copy takes all of it.*");
            }
            let copy = kit::copy(view, "Copy", text, "Copied");
            return ("Result".into(), kit::detail(&markdown, vec![], vec![copy]));
        }
        let command = kit::text(screen, "command");
        let mut input = kit::field("TextArea", "jsonValue", "JSON", "", "Enter your JSON here");
        if let Some(error) = screen["error"].as_str() {
            input["props"]["error"] = json!(error);
        }
        let mut fields = vec![input];
        match command {
            "json2Swift" => {
                let options = ["Struct", "Class"].map(|name| ui::node("Form.Dropdown.Item", json!({"value": name, "title": name}), vec![]));
                let mut option = kit::field("Dropdown", "option", "Type", kit::text(screen, "option"), "");
                option["children"] = json!(options);
                fields.push(option);
            }
            "json2ObjectiveC" => fields.push(kit::field("TextField", "prefix", "Prefix", "", "Letters before every class name")),
            _ => {}
        }
        if command != "jsonFormat" {
            fields.push(kit::field("TextField", "name", "Root Name", "", "Empty: the first key of the JSON"));
        }
        let submit = view.submit(if command == "jsonFormat" { "Format" } else { "Generate" }, "convert", Value::Null);
        (title(command).into(), kit::form(fields, vec![submit]))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (command, fields) = (kit::text(screen, "command").to_owned(), payload["formValues"].clone());
        let input = kit::text(&fields, "jsonValue").to_owned();
        let option = json!(if fields["option"] == "Class" { "Class" } else { "Struct" });
        let done = if input.trim().is_empty() {
            Err("Enter the JSON first".to_owned())
        } else if input.len() > LONGEST {
            Err("This JSON is too long. At most 512 KB fit.".into())
        } else {
            let command = command.clone();
            kit::blocking(move || Ok(convert(&command, &input, &fields))).await?
        };
        match done {
            Ok((text, language)) => {
                if command == "json2Swift" {
                    screen["option"] = option.clone();
                    kit::change(ctx, "option", move |_| option).await?;
                }
                screen["error"] = Value::Null;
                Ok(After::Push(json!({"kind": "result", "text": text, "language": language})))
            }
            Err(why) => {
                screen["error"] = json!(why);
                Err(Fault::titled("Invalid JSON", why))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tools, ctx, command, op, payload, state).await
}
