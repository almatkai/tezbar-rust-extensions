//! Klu: the AI actions of a workspace, what they answered, and a form that sends them a prompt.
//!
//! The addresses are those of the official `@kluai/core` package, which the original uses.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.klu.ai/v1";
const SITE: &str = "https://app.klu.ai";
/// The chosen application, and the chosen view of every action.
const STORE: &str = "choices";
const VIEWS: [&str; 4] = ["Data", "Version", "Skill", "Context"];
/// More than this of one text is not kept.
const LONGEST: usize = 100_000;

fn token(payload: &Value) -> Result<&str, Fault> {
    kit::key(payload, "apiKey").ok_or_else(|| Fault::setup("API Key Missing", "Enter the API key of your Klu workspace in the extension settings."))
}

async fn send(request: web::Request, key: &str) -> Result<Value, Fault> {
    let reply = request.bearer(key).header("Accept", "application/json").limit(16 * 1024 * 1024).send().await?;
    match reply.status {
        401 => Err(Fault::setup("API Key Not Accepted", "Klu did not accept the API key. Check it in the extension settings.")),
        403 => Err(Fault::setup("No Access", "Klu refused this request (HTTP 403): the key may lack the rights, or Klu blocks this network.")),
        _ => kit::judge(&reply, "Klu"),
    }
}

async fn get(key: &str, path: &str) -> Result<Value, Fault> {
    send(web::Request::get(format!("{API}/{path}")).timeout(20), key).await
}

/// Klu's ids become a part of an address.
fn id(value: &Value) -> String {
    sdk::encode_component(&kit::show(value))
}

/// Text that may have several lines; objects as JSON.
fn words(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => ui::bounded(text, LONGEST),
        other => ui::bounded(&other.to_string(), LONGEST),
    }
}

fn since(value: &Value) -> String {
    value.as_str().and_then(kit::moment).map_or("-".into(), |at| kit::distance(kit::now(), at))
}

fn at(value: &Value) -> i64 {
    value.as_str().and_then(kit::moment).unwrap_or(0)
}

/// The names of the models by action. An action whose model is unknown is simply not in it.
async fn models(key: &str, actions: &[Value]) -> HashMap<String, String> {
    let ask = |kind: &'static str| {
        let key = key.to_owned();
        move |id: String| {
            let key = key.clone();
            async move {
                let answer = get(&key, &format!("{kind}/{}", sdk::encode_component(&id))).await.ok();
                (id, answer)
            }
        }
    };
    let ids: Vec<String> = actions.iter().take(200).map(|action| kit::show(&action["guid"])).collect();
    let used: Vec<(String, String)> = kit::fan_out(ids, 6, ask("actions")).await.into_iter().filter_map(|(id, answer)| Some((id, kit::show(&answer?["model"])))).filter(|(_, model)| !model.is_empty()).collect();
    let mut wanted: Vec<String> = used.iter().map(|(_, model)| model.clone()).collect();
    wanted.sort();
    wanted.dedup();
    let names: HashMap<String, String> = kit::fan_out(wanted, 6, ask("models")).await.into_iter().filter_map(|(id, answer)| Some((id, kit::show(&answer?["llm"])))).collect();
    used.into_iter().filter_map(|(action, model)| Some((action, names.get(&model)?.clone()))).collect()
}

/// The workspace, its applications and the actions of the chosen one.
async fn catalog(ctx: &ExtensionContext, key: &str, screen: &mut Value) -> Result<(), Fault> {
    let workspace = get(key, "workspace/current").await?;
    if id(&workspace["project_guid"]).is_empty() {
        return Err(kit::unreadable("Klu"));
    }
    screen["slug"] = json!(kit::show(&workspace["slug"]).to_lowercase());
    let apps = get(key, &format!("workspace/{}/apps", id(&workspace["project_guid"]))).await?;
    if !apps.is_array() {
        return Err(kit::unreadable("Klu"));
    }
    let apps: Vec<Value> = kit::array(&apps).iter().take(500).map(|app| json!({"guid": kit::show(&app["guid"]), "id": kit::show(&app["id"]), "name": kit::show(&app["name"])})).collect();
    let saved = sdk::read_store(ctx, STORE).await?["app"].clone();
    let chosen = apps.iter().find(|app| app["guid"] == saved).or(apps.first()).cloned().unwrap_or_default();
    screen["apps"] = json!(apps);
    screen["app"] = chosen.clone();
    let mut actions = if chosen.is_null() { json!([]) } else { get(key, &format!("apps/{}/actions", id(&chosen["guid"]))).await? };
    let Some(actions) = actions.as_array_mut() else { return Err(kit::unreadable("Klu")) };
    // Active ones first, then the latest change.
    actions.sort_by_key(|action| (action["status"] != "ACTIVE", -at(&action["updatedAt"])));
    actions.truncate(1000);
    let names = if screen["kind"] == "actions" { models(key, actions).await } else { HashMap::new() };
    let row = |action: &Value| {
        let guid = kit::show(&action["guid"]);
        let variables: Vec<String> = kit::array(&action["meta_data"]["variables"]).iter().map(kit::show).filter(|name| !name.is_empty()).take(50).collect();
        json!({"model": names.get(&guid), "guid": guid, "name": kit::show(&action["name"]), "about": kit::show(&action["description"]), "status": kit::show(&action["status"]), "updated": action["updatedAt"].as_str(), "variables": variables})
    };
    screen["actions"] = actions.iter().map(row).collect();
    Ok(())
}

/// One of the four views of an action, as rows to draw.
async fn view_of(key: &str, guid: &str, view: &str) -> Result<Value, Fault> {
    let path = |part: &str| format!("actions/{}/{part}", sdk::encode_component(guid));
    let mut answer = get(key, &path(match view {
        "Version" => "versions",
        "Skill" => "skills",
        "Context" => "context",
        _ => "data",
    }))
    .await?;
    if view == "Version" {
        answer = answer["data"].clone();
    }
    let Some(found) = answer.as_array_mut() else { return Err(kit::unreadable("Klu")) };
    if view != "Data" {
        return Ok(found.iter().take(1000).map(|one| {
            let name = if view == "Version" { &one["guid"] } else { &one["name"] };
            let about = if view == "Context" { &one["description"] } else { &one["metadata"] };
            let time = if view == "Version" { &one["updatedAt"] } else { &one["created_at"] };
            json!({"name": kit::show(name), "about": if view == "Version" { String::new() } else { ui::clean_line(&words(about), 300) }, "environment": kit::show(&one["environment"]), "time": time.as_str()})
        }).collect());
    }
    found.sort_by_key(|one| -at(&one["createdAt"]));
    let mut size = 0;
    let mut rows = vec![];
    for one in found.iter().take(1000) {
        let (more, texts) = (&one["meta_data"], [words(&one["input"]), words(&one["output"]), words(&one["full_prompt_sent"])]);
        size += texts.iter().map(String::len).sum::<usize>();
        if size > 4_000_000 {
            break;
        }
        let [input, output, prompt] = texts;
        let shown = |value: &Value| if value.as_f64() == Some(0.0) { String::new() } else { kit::show(value) };
        rows.push(json!({
            "guid": kit::show(&one["guid"]), "input": input, "output": output, "prompt": prompt, "time": one["createdAt"].as_str(),
            "source": kit::show(&more["source"]), "cost": shown(&more["generationCost"]), "latency": shown(&one["latency"]),
            "in": shown(&one["num_input_tokens"]), "inCost": shown(&more["inputCost"]), "out": shown(&one["num_output_tokens"]), "outCost": shown(&more["outputCost"]),
        }));
    }
    Ok(json!(rows))
}

/// What the form holds, in the shape that Klu wants: one text, or a text for every variable.
fn input(variables: &[Value], form: &Value, guid: &str) -> Result<Value, Fault> {
    let field = |name: String| form[name].as_str().filter(|text| !text.trim().is_empty() && text.len() <= 500_000).map(str::to_owned);
    if variables.is_empty() {
        return field(format!("prompt-{guid}")).map(Value::String).ok_or_else(|| Fault::titled("Prompt Is Empty", "Write a prompt first."));
    }
    let mut out = json!({});
    for (index, name) in variables.iter().enumerate() {
        let name = name.as_str().unwrap_or_default();
        out[name] = json!(field(format!("v{index}-{guid}")).ok_or_else(|| Fault::titled("A Field Is Empty", format!("Enter a value for {name}.")))?);
    }
    Ok(out)
}

struct Klu;

impl Klu {
    fn data_rows(screen: &Value, view: &mut View) -> (Vec<Value>, bool) {
        let all = kit::array(&screen["rows"]);
        let (rows, more) = kit::visible(screen, all.iter(), |row| format!("{} {}", kit::text(row, "input"), kit::text(row, "output")));
        // All panels together stay within what the app draws.
        let room = (1_000_000 / rows.len().max(1)).min(50_000);
        let again = kit::refresh(view);
        let mut out = vec![];
        for (index, row) in rows.into_iter().enumerate() {
            let guid = kit::text(row, "guid");
            let title = ui::clean_line(kit::text(row, "input"), 200);
            let link = format!("{SITE}/{}/apps/{}/data?action={}&guid={}", id(&screen["slug"]), id(&screen["app"]), id(&screen["guid"]), sdk::encode_component(guid));
            let mut actions: Vec<String> = [("input", "Copy Input"), ("output", "Copy Output"), ("prompt", "Copy Prompt")].iter().map(|(part, name)| view.action(name, "copy-part", json!({"guid": guid, "part": part}))).collect();
            actions.extend([kit::open(view, "Open in Browser", &link), kit::copy(view, "Copy Link", &link, "Copied the link"), again.clone()]);
            let mut item = Row { id: &index.to_string(), title: if title.is_empty() { "No input given" } else { &title }, actions, ..Row::default() }.build();
            let output = kit::text(row, "output");
            let with = |before: &str, name: &str, after: &str| Some(kit::text(row, name)).filter(|value| !value.is_empty()).map_or(String::new(), |value| format!("{before}{value}{after}"));
            let mut facts = vec![
                Fact::Label("Source", with("", "source", "")),
                Fact::Label("Generation cost", with("$", "cost", "")),
                Fact::Label("Latency", with("", "latency", " ms")),
                Fact::Label("Created at", since(&row["time"])),
            ];
            for (tokens, cost, count, price) in [("in", "inCost", "Input token", "Input cost"), ("out", "outCost", "Output token", "Output cost")] {
                if !kit::text(row, tokens).is_empty() && !kit::text(row, cost).is_empty() {
                    facts.extend([Fact::Line, Fact::Label(count, with("", tokens, "")), Fact::Label(price, with("$", cost, ""))]);
                }
            }
            let shown = ui::bounded(output, room);
            let shown = if output.is_empty() { "No response".into() } else if shown.len() < output.len() { format!("{shown}\n\n*The rest is left out here. Copy Output has all of it.*") } else { shown };
            kit::aside(&mut item, &shown, facts);
            out.push(item);
        }
        (out, more)
    }

    fn form(screen: &Value, view: &mut View) -> Value {
        let mut fields = vec![];
        let mut action = screen["action"].clone();
        if screen["kind"] == "send" {
            let options = |list: &Value| kit::array(list).iter().map(|one| (kit::text(one, "guid").to_owned(), kit::text(one, "name").to_owned())).collect::<Vec<_>>();
            let actions = kit::array(&screen["actions"]);
            action = actions.iter().find(|one| one["guid"] == screen["picked"]).or(actions.first()).cloned().unwrap_or_default();
            for (id, title, chosen, list) in [("application", "Application", kit::text(&screen["app"], "guid"), &screen["apps"]), ("action", "Action", kit::text(&action, "guid"), &screen["actions"])] {
                let mut field = kit::choice(id, title, chosen, options(list));
                field["props"]["value"] = json!(chosen);
                kit::live(view, &mut field, id);
                fields.push(field);
            }
        }
        let again = kit::refresh(view);
        if action.is_null() {
            fields.push(kit::describe("No Action", "This application has no action yet. Create one on app.klu.ai, then refresh."));
            return kit::form(fields, vec![again]);
        }
        let (guid, variables) = (kit::text(&action, "guid"), kit::array(&action["variables"]));
        if variables.is_empty() {
            fields.push(kit::field("TextArea", &format!("prompt-{guid}"), "Prompt", json!(""), json!({"placeholder": "Enter a prompt"})));
        }
        for (index, name) in variables.iter().enumerate() {
            fields.push(kit::field("TextArea", &format!("v{index}-{guid}"), &kit::show(name).to_uppercase(), json!(""), json!({"placeholder": "Enter value"})));
        }
        let send = view.submit("Send Prompt", "send", action.clone());
        kit::form(fields, vec![send, again])
    }

    /// The screen with everything about one action.
    fn action_screen(screen: &Value, guid: &str) -> Value {
        json!({"kind": "action", "search": "here", "guid": guid, "slug": screen["slug"], "app": if screen["app"].is_object() { &screen["app"]["id"] } else { &screen["app"] }})
    }
}

impl App for Klu {
    fn home(&self, command: &str, _: &Value) -> Value {
        if command == "send-prompt" { json!({"kind": "send"}) } else { json!({"kind": "actions", "search": "here"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let key = token(payload)?;
        match kit::text(screen, "kind") {
            "form" => {}
            "action" => {
                let guid = kit::text(screen, "guid").to_owned();
                let saved = sdk::read_store(ctx, STORE).await?["views"][&guid].clone();
                let view = VIEWS.into_iter().find(|view| saved == *view).unwrap_or(VIEWS[0]);
                screen["view"] = json!(view);
                screen["rows"] = json!([]);
                screen["rows"] = view_of(key, &guid, view).await?;
            }
            _ => catalog(ctx, key, screen).await?,
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        match kit::text(screen, "kind") {
            "action" => Some(view.dropdown("Select a view", kit::text(screen, "view"), "view", VIEWS.iter().map(|name| (*name, *name)))),
            "actions" => {
                let apps = kit::array(&screen["apps"]);
                let options = apps.iter().map(|app| (kit::text(app, "guid"), kit::text(app, "name")));
                (!apps.is_empty()).then(|| view.dropdown("Select an application", kit::text(&screen["app"], "guid"), "application", options))
            }
            _ => None,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = kit::text(screen, "kind");
        if kind == "form" || kind == "send" {
            return ("Send Prompt".into(), Self::form(screen, view));
        }
        if kind == "actions" {
            let (rows, more) = kit::visible(screen, kit::array(&screen["actions"]).iter(), |row| format!("{} {}", kit::text(row, "name"), kit::text(row, "about")));
            let again = kit::refresh(view);
            let mut children = vec![];
            for row in rows {
                let guid = kit::text(row, "guid");
                let model = kit::text(row, "model");
                let short: String = model.chars().take(20).collect();
                let model = if model.is_empty() { "No model".into() } else if short.len() < model.len() { format!("{short}...") } else { short };
                let actions = vec![
                    view.action("Open Action", "push", Self::action_screen(screen, guid)),
                    view.action("Send Prompt", "push", json!({"kind": "form", "action": row, "slug": screen["slug"], "app": screen["app"]["id"]})),
                    again.clone(),
                ];
                let status = kit::text(row, "status");
                let icon = if status == "ACTIVE" { kit::icon("🟢", "green") } else { kit::icon("⚪️", "secondary") };
                children.push(Row { id: guid, title: kit::text(row, "name"), subtitle: kit::text(row, "about"), icon, extras: vec![status.into(), model, since(&row["updated"])], actions }.build());
            }
            if children.is_empty() {
                children.push(kit::nothing("No Action Found", if kit::text(screen, "query").is_empty() { "This application has no action yet." } else { "No action matches these words." }, &[again]));
            }
            return ("Search Actions".into(), kit::list(children, kit::props(screen, "Search actions", more)));
        }
        let name = kit::text(screen, "view");
        let hint = format!("Search {}", name.to_lowercase());
        let data = name == VIEWS[0];
        let (mut children, more) = if data {
            Self::data_rows(screen, view)
        } else {
            let (rows, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", kit::text(row, "name"), kit::text(row, "about")));
            let again = kit::refresh(view);
            let draw = |(index, row): (usize, &Value)| {
                let mut actions = vec![again.clone()];
                if name == "Version" {
                    actions.insert(0, kit::copy(view, "Copy ID", kit::text(row, "name"), "Copied the ID"));
                }
                let time = if name == "Context" { String::new() } else { since(&row["time"]) };
                Row { id: &index.to_string(), title: kit::text(row, "name"), subtitle: kit::text(row, "about"), extras: vec![kit::text(row, "environment").into(), time], actions, icon: Value::Null }.build()
            };
            (rows.into_iter().enumerate().map(draw).collect(), more)
        };
        let props = kit::props(screen, &hint, more);
        let empty = children.is_empty();
        if empty {
            let again = kit::refresh(view);
            children.push(kit::nothing("Nothing Here", if kit::text(screen, "query").is_empty() { "Klu has nothing of this kind for the action." } else { "Nothing matches these words." }, &[again]));
        }
        ("Action".into(), kit::list(children, if data && !empty { kit::with_panel(props) } else { props }))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = kit::text(&payload["formValues"], "value").to_owned();
        match verb {
            "application" if screen["app"]["guid"] == value => {}
            "application" => {
                kit::change(ctx, STORE, "app", move |_| json!(value)).await?;
                return Ok(After::Reload);
            }
            "action" => screen["picked"] = json!(value),
            "view" if screen["view"] == value => {}
            "view" => {
                let guid = kit::text(screen, "guid").to_owned();
                let keep = move |old: Value| {
                    // Enough for everyday use, and the file cannot grow without end.
                    let mut views = old.as_object().filter(|views| views.len() < 500).cloned().unwrap_or_default();
                    views.insert(guid, json!(value));
                    Value::Object(views)
                };
                kit::change(ctx, STORE, "views", keep).await?;
                screen["query"] = json!("");
                return Ok(After::Reload);
            }
            "copy-part" => {
                let row = kit::array(&screen["rows"]).iter().find(|row| row["guid"] == data["guid"]).ok_or("That entry is no longer in the list")?;
                let part = kit::text(&data, "part");
                let text = kit::text(row, part);
                if text.is_empty() {
                    return Err(Fault::titled("Nothing to Copy", format!("This entry has no {part}.")));
                }
                ui::copy_text(ctx, text, "Copied").await?;
                return Ok(After::Said(format!("Copied the {part}")));
            }
            "send" => {
                let guid = kit::text(&data, "guid");
                let input = input(kit::array(&data["variables"]), &payload["formValues"], guid)?;
                let body = json!({"input": input, "action": guid, "streaming": false, "async_mode": false});
                send(web::Request::post(format!("{API}/actions/"), body).timeout(150), token(payload)?).await?;
                return Ok(After::Push(Self::action_screen(screen, guid)));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Klu, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_have_the_shape_of_the_action() {
        assert_eq!(input(&[], &json!({"prompt-g": "Привет 👋"}), "g").unwrap(), "Привет 👋");
        let two = [json!("name"), json!("Town")];
        assert_eq!(input(&two, &json!({"v0-g": "a", "v1-g": "b"}), "g").unwrap(), json!({"name": "a", "Town": "b"}));
        for form in [json!({}), json!({"v0-g": "a", "v1-g": "  "}), json!({"v0-x": "a", "v1-x": "b"}), Value::Null] {
            assert!(input(&two, &form, "g").is_err());
        }
        assert!(input(&[], &json!({"prompt-g": ""}), "g").is_err());
    }

    #[test]
    fn values_become_text() {
        assert_eq!((words(&Value::Null), words(&json!("a\nb\u{7}")), words(&json!({"a": 1}))), (String::new(), "a\nb".into(), "{\"a\":1}".into()));
        assert_eq!((since(&json!("?")), id(&json!("a/b?c"))), ("-".into(), "a%2Fb%3Fc".into()));
    }
}
