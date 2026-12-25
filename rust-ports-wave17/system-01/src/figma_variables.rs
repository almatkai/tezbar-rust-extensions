//! Figma Variables: the variable collections of one Figma file, their values and code syntax.
use crate::shared;
use serde_json::{json, Value};
use shared::Step;
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

/// The value Figma uses for each platform, and its name.
const SYNTAX: [(&str, &str); 3] = [("WEB", "Web"), ("iOS", "iOS"), ("ANDROID", "Android")];

fn syntax<'a>(variable: &'a Value, platform: &str) -> &'a str {
    variable["codeSyntax"][platform].as_str().filter(|text| !text.trim().is_empty()).unwrap_or("N/A")
}

async fn load(token: &str, file: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let address = format!("https://api.figma.com/v1/files/{file}/variables/local");
    shared::cached(&shared::account_key(token, file), fresh, async {
        let reply = Request::get(address).header("X-Figma-Token", token).limit(48 * 1024 * 1024).timeout(30).send().await?;
        let said = reply.json().map(|body| shared::show(&body["message"])).unwrap_or_default();
        match reply.status {
            401 | 403 => {
                let said = if said.is_empty() { String::new() } else { format!(" Figma says: {}.", said.trim_end_matches('.')) };
                return Err(format!("Figma refused the access token.{said} The token in the settings needs the scope to read variables, and Figma offers this only to Enterprise organizations."));
            }
            404 => return Err("Figma did not find the file. Check the file key in the settings.".into()),
            _ => {}
        }
        let body = reply.success()?.json()?;
        if body["error"] == true || !body["meta"]["variableCollections"].is_object() {
            return Err("Figma sent an answer without variable collections".into());
        }
        Ok(body["meta"].clone())
    })
    .await
}

fn number(value: f64) -> String {
    // Figma stores 32-bit numbers, which look like 0.10000000149011612 with all digits.
    let rounded = (value * 10_000.0).round() / 10_000.0;
    format!("{rounded}")
}

fn channel(value: &Value) -> String {
    number((value.as_f64().unwrap_or_default().clamp(0.0, 1.0) * 255.0).round())
}

/// The value of a variable in one mode, as text.
fn shown(value: &Value, variables: &Value) -> String {
    if value["type"] == "VARIABLE_ALIAS" {
        let name = shared::show(&variables[ui::text(value, "id")]["name"]);
        return if name.is_empty() { "Unknown".into() } else { name };
    }
    if ["r", "g", "b"].iter().all(|part| value[part].is_number()) {
        let alpha = number(value["a"].as_f64().unwrap_or(1.0));
        return format!("rgba({}, {}, {}, {alpha})", channel(&value["r"]), channel(&value["g"]), channel(&value["b"]));
    }
    match value {
        Value::Bool(yes) => if *yes { "True" } else { "False" }.into(),
        Value::Number(_) => value.as_f64().map(number).unwrap_or_default(),
        Value::String(_) => shared::show(value),
        _ => "Unknown".into(),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"s": "collections", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, _) => {
            if verb == "syntax" {
                let choice = SYNTAX.iter().map(|(value, _)| *value).find(|value| *value == shared::typed(payload, "value"));
                shared::change_top(state, &json!({"syntax": choice.unwrap_or("WEB")}));
            }
            false
        }
    };
    let (Some(token), Some(file)) = (shared::key(payload, "accessToken"), shared::key(payload, "fileKey")) else {
        return Ok(shared::setup(state, "Figma Is Not Set Up", "Enter an access token and the key of a Figma file in the settings."));
    };
    if !file.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') {
        let text = "The file key in the settings is not valid. It is the part after figma.com/design/ in the address of the file.";
        return Ok(shared::setup(state, "Figma Is Not Set Up", text));
    }
    let data = match load(&token, &file, fresh).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Variables Not Available", &reason)),
    };
    let screen = shared::top(state);
    Ok(match ui::text(&screen, "s") {
        "variables" => draw_variables(state, &data, &screen),
        "variable" => draw_variable(state, &data, &screen),
        _ => draw_collections(state, &data),
    })
}

fn draw_collections(state: &mut Value, data: &Value) -> Value {
    let mut view = View::default();
    let general = [view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    let mut rows = vec![];
    for (id, collection) in data["variableCollections"].as_object().into_iter().flatten() {
        if !collection.is_object() || collection["remote"] == true {
            continue;
        }
        let mut actions = vec![view.action("View Variables", "push", json!({"s": "variables", "q": "", "id": id, "syntax": "WEB"}))];
        actions.extend(general.clone());
        let count = shared::count(shared::list(&collection["variableIds"]).len(), "variable");
        rows.push(shared::row(id, &shared::show(&collection["name"]), "", "Folder", &[count], &actions));
    }
    if rows.is_empty() {
        return shared::notice(state, view, "No Collections", "This file has no variable collections of its own.", &general);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search collections", "actionIds": general}), rows);
    shared::finish(state, view, "Figma Variables", root)
}

fn draw_variables(state: &mut Value, data: &Value, screen: &Value) -> Value {
    let (id, platform) = (ui::text(screen, "id"), ui::text(screen, "syntax"));
    let mut view = View::default();
    let menu = view.dropdown("Select Syntax Type", platform, "syntax", SYNTAX.into_iter());
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (key, variable) in data["variables"].as_object().into_iter().flatten() {
        if variable["variableCollectionId"].as_str() != Some(id) {
            continue;
        }
        let code = syntax(variable, platform);
        let mut actions = vec![view.action("View Details", "push", json!({"s": "variable", "id": key, "collection": id}))];
        actions.push(view.action("Copy Code Syntax", "copy", code));
        shared::shortcut(&mut view, &["opt"], "arrowDown");
        actions.push(refresh.clone());
        rows.push(shared::row(key, &shared::show(&variable["name"]), "", "Code", &[shared::line(code)], &actions));
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Variables", "This collection has no variables.", std::slice::from_ref(&refresh)));
    }
    let title = shared::show(&data["variableCollections"][id]["name"]);
    let props = json!({"searchBarPlaceholder": "Search variables", "searchBarAccessory": menu, "actionIds": [refresh]});
    shared::finish(state, view, &title, ui::node("List", props, rows))
}

fn draw_variable(state: &mut Value, data: &Value, screen: &Value) -> Value {
    let variable = &data["variables"][ui::text(screen, "id")];
    let mut view = View::default();
    if !variable.is_object() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        return shared::notice(state, view, "Variable Not Found", "It is no longer in the Figma file.", &[refresh]);
    }
    let modes = shared::list(&data["variableCollections"][ui::text(screen, "collection")]["modes"]);
    let name = shared::show(&variable["name"]);
    let safe = |text: &str| ui::escape_markdown(text);
    let mut text = format!("# {}\n\n**Type:** {}\n\n", safe(&name), safe(&shared::show(&variable["resolvedType"])));
    let description = ui::bounded(ui::text(variable, "description"), 20_000);
    if !description.trim().is_empty() {
        text += &format!("**Description**\n\n{}\n\n", safe(description.trim()));
    }
    text += "**Values by Mode**\n\n";
    for (mode, value) in variable["valuesByMode"].as_object().into_iter().flatten() {
        let known = modes.iter().find(|known| known["modeId"].as_str() == Some(mode)).map(|known| shared::show(&known["name"]));
        let mode = known.filter(|name| !name.is_empty()).unwrap_or_else(|| "Unknown Mode".into());
        text += &format!("- **{}:** {}\n", safe(&mode), safe(&shown(value, &data["variables"])));
    }
    let mut facts = vec![];
    let mut actions = vec![];
    for ((platform, title), key) in SYNTAX.into_iter().zip(["arrowLeft", "arrowRight", "arrowDown"]) {
        let code = syntax(variable, platform);
        facts.push(shared::tags("Detail", &format!("Code Syntax {title}"), &[shared::line(code)]));
        actions.push(view.action(&format!("Copy Code Syntax ({title})"), "copy", code));
        shared::shortcut(&mut view, &["opt"], key);
    }
    let root = shared::detail(&text, facts, &actions);
    shared::finish(state, view, &format!("Details for {name}"), root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_become_text() {
        let variables = json!({"V:1": {"name": "цвет/основной"}});
        for (value, expected) in [
            (json!({"type": "VARIABLE_ALIAS", "id": "V:1"}), "цвет/основной"),
            (json!({"type": "VARIABLE_ALIAS", "id": "V:2"}), "Unknown"),
            (json!({"r": 0.2, "g": 0.501_960_813_999_176, "b": 1, "a": 0.100_000_001_490_116_12}), "rgba(51, 128, 255, 0.1)"),
            (json!({"r": 1, "g": 1, "b": 1}), "rgba(255, 255, 255, 1)"),
            (json!(16), "16"),
            (json!(1.5), "1.5"),
            (json!("Inter"), "Inter"),
            (json!(true), "True"),
            (json!(null), "Unknown"),
            (json!([1]), "Unknown"),
        ] {
            assert_eq!(shown(&value, &variables), expected);
        }
        assert_eq!((syntax(&json!({"codeSyntax": {"WEB": "--a"}}), "WEB"), syntax(&json!({}), "iOS"), syntax(&json!(5), "WEB")), ("--a", "N/A", "N/A"));
    }
}
