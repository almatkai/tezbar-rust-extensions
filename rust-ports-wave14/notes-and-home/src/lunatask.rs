//! Lunatask encrypts names end to end, so its API can take new tasks but cannot list areas.
//! The user names the areas here; their ids are private and stay in the system's vault.
use crate::{
    shared::{self, ACTION, DISPOSE, RUN},
    vault,
};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::Request;

const NAME: &str = "Lunatask";
const VAULT: &str = "lunatask-areas";
const HELP: &str = "https://lunatask.app/api/authentication";
const TASKS: &str = "https://api.lunatask.app/v1/tasks";
const STATUSES: [(&str, &str); 5] =
    [("later", "Later"), ("next", "Next"), ("started", "In Progress"), ("waiting", "Waiting"), ("completed", "Completed")];
const PRIORITIES: [(&str, &str); 5] = [("2", "Highest"), ("1", "High"), ("0", "Normal"), ("-1", "Low"), ("-2", "Lowest")];

async fn areas(ctx: &ExtensionContext) -> Result<Map<String, Value>, String> {
    Ok(vault::load(ctx, VAULT).await?["areas"].as_object().cloned().unwrap_or_default())
}

async fn keep(ctx: &ExtensionContext, areas: Map<String, Value>) -> Result<(), String> {
    vault::save(ctx, VAULT, json!({"areas": areas})).await
}

/// The JSON of a new task, or the first thing wrong with the form.
fn task(payload: &Value, area: &str) -> Result<Value, String> {
    let name = shared::typed(payload, "nameField");
    if name.is_empty() {
        return Err("Give the task a name".into());
    }
    let known = |id: &str, options: &[(&str, &str)], fallback: &str| {
        let value = shared::typed(payload, id);
        options.iter().map(|(v, _)| *v).find(|v| *v == value).unwrap_or(fallback).to_owned()
    };
    let priority: i64 = known("priorityField", &PRIORITIES, "0").parse().unwrap_or(0);
    let mut body = json!({"area_id": area, "name": name, "status": known("statusField", &STATUSES, "later"), "priority": priority});
    let note = shared::typed(payload, "noteField");
    if !note.is_empty() {
        body["note"] = json!(note);
    }
    let date = shared::typed(payload, "dateField");
    if !date.is_empty() {
        let day = shared::typed_moment(&date).ok_or("Write the date as 2026-01-31")?;
        body["scheduled_on"] = json!(day.format("%Y-%m-%d").to_string());
    }
    Ok(body)
}

fn done(state: &mut Value, title: &str, text: &str, again: &str) -> Value {
    let mut view = View::default();
    view.action(again, "again", Value::Null);
    let root = shared::detail(&format!("# {title}\n\n{}", ui::escape_markdown(text)), vec![]);
    view.finish(state, title, root)
}

fn area_form(state: &mut Value, back: bool) -> Value {
    let mut view = View::default();
    view.submit("Save Area", "save-area", Value::Null);
    let mut root = ui::node("Form", json!({}), vec![
        shared::note("", "In Lunatask, open the area's settings and choose Copy Area ID."),
        shared::required(shared::input("TextField", "areaNameField", "Name", "", "Work")),
        shared::required(shared::input("PasswordField", "areaIDField", "Area ID", "", "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx")),
    ]);
    if back {
        shared::go_back(&mut view, &mut root);
    }
    view.finish(state, "Add Area", root)
}

async fn task_form(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let areas = areas(ctx).await?;
    let mut view = View::default();
    view.submit("Add Task", "save-task", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let mut fields = vec![
        shared::required(shared::input("TextField", "nameField", "Name", "", "What needs to be done")),
        shared::input("TextArea", "noteField", "Note", "", "Markdown works here"),
    ];
    if !areas.is_empty() {
        let names = std::iter::once(("", "Default Area")).chain(areas.keys().map(|name| (name.as_str(), name.as_str())));
        fields.push(shared::choice("areaIDField", "Area", "", names));
    }
    fields.push(shared::choice("statusField", "Status", "later", STATUSES));
    fields.push(shared::choice("priorityField", "Priority", "0", PRIORITIES));
    fields.push(shared::input("DatePicker", "dateField", "Scheduled For", "", ""));
    Ok(view.finish(state, "New Task", ui::node("Form", json!({}), fields)))
}

async fn area_list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let areas = areas(ctx).await?;
    let mut view = View::default();
    let mut rows = vec![];
    for (index, name) in areas.keys().enumerate() {
        let add = view.action("Add Area", "add", Value::Null);
        let delete = view.action("Delete Area", "delete", name.as_str());
        shared::destructive(&mut view, &delete);
        rows.push(ui::list_item(&format!("area-{index}"), name, "", None, vec![add, delete]));
    }
    let body = if rows.is_empty() {
        let add = view.action("Add Area", "add", Value::Null);
        ui::empty("List.EmptyView", "No extra areas yet", "New tasks go to the default area from the settings.", &[add])
    } else {
        ui::section("Areas", rows)
    };
    Ok(view.finish(state, "Lunatask Areas", shared::list(json!({"searchBarPlaceholder": "Filter areas"}), vec![body])))
}

async fn render(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    // The area commands work on this computer only and need no key.
    match command {
        "add-area" => return Ok(area_form(state, false)),
        "list-areas" if state["adding"] == true => return Ok(area_form(state, true)),
        "list-areas" => return area_list(ctx, state).await,
        _ => {}
    }
    let missing = shared::credential(payload, "accessToken", "Lunatask access token")
        .and_then(|_| shared::credential(payload, "defaultAreaId", "default area ID"));
    match missing {
        Ok(_) => task_form(ctx, state).await,
        Err(text) => Ok(shared::setup(state, NAME, &text, HELP)),
    }
}

async fn save_task(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let token = shared::credential(payload, "accessToken", "Lunatask access token")?;
    let default = shared::credential(payload, "defaultAreaId", "default area ID")?;
    let chosen = shared::typed(payload, "areaIDField");
    let area = if chosen.is_empty() {
        default
    } else {
        areas(ctx).await?.get(&chosen).and_then(Value::as_str).map(str::to_owned).ok_or("This area was deleted. Choose another one.")?
    };
    let body = task(payload, &area)?;
    let name = ui::text(&body, "name").to_owned();
    let request = Request::post(TASKS, body).header("Authorization", format!("bearer {token}"));
    if let Err(failure) = shared::call(request, NAME, &[&token, &area]).await {
        return Err(match failure.status {
            401 => "Lunatask did not accept your access token. Check it in the extension settings.".into(),
            402 => "Your Lunatask plan does not allow more tasks through the API.".into(),
            404 => "Lunatask does not know this area. Check its ID.".into(),
            _ => failure.into(),
        });
    }
    Ok(done(state, "Task added", &name, "Add Another"))
}

async fn save_area(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let name = shared::line_or(&shared::typed(payload, "areaNameField"), 80, "");
    let id = shared::typed(payload, "areaIDField");
    if name.is_empty() {
        return Err("Give the area a name".into());
    }
    if !shared::plain_id(&id) {
        return Err("This is not an area ID. In Lunatask, open the area's settings and choose Copy Area ID.".into());
    }
    let mut known = areas(ctx).await?;
    if known.contains_key(&name) {
        let question = format!("Replace the ID of “{name}”?");
        if !shared::confirm(ctx, &question, "An area with this name is already saved.", "Replace").await {
            return Ok(sdk::unchanged());
        }
    }
    known.insert(name.clone(), json!(id));
    keep(ctx, known).await?;
    if command == "list-areas" {
        state["adding"] = json!(false);
        return Ok(shared::with_toast(area_list(ctx, state).await?, "Area saved"));
    }
    Ok(done(state, "Area saved", &name, "Add Another"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({}),
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return render(ctx, command, payload, state).await };
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "save-task" => return save_task(ctx, payload, state).await,
                "save-area" => return save_area(ctx, command, payload, state).await,
                "add" => state["adding"] = json!(true),
                "back" => state["adding"] = json!(false),
                "delete" => {
                    let name = data.as_str().unwrap_or_default();
                    let question = format!("Delete the area “{name}” here?");
                    if !shared::confirm(ctx, &question, "The area and its tasks stay in Lunatask.", "Delete Area").await {
                        return Ok(sdk::unchanged());
                    }
                    let mut known = areas(ctx).await?;
                    known.remove(name);
                    keep(ctx, known).await?;
                }
                _ => {}
            }
        }
        _ => {}
    }
    render(ctx, command, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_a_task() {
        let form = |values: Value| task(&json!({"formValues": values}), "a1");
        assert_eq!(form(json!({"nameField": " Купить 🎁 "})).unwrap(), json!({"area_id": "a1", "name": "Купить 🎁", "status": "later", "priority": 0}));
        let full = json!({"nameField": "x", "noteField": "n", "statusField": "next", "priorityField": "-2", "dateField": "2026-03-05"});
        assert_eq!(form(full).unwrap(), json!({"area_id": "a1", "name": "x", "note": "n", "status": "next", "priority": -2, "scheduled_on": "2026-03-05"}));
        assert_eq!(form(json!({"nameField": "x", "statusField": "bogus", "priorityField": "99"})).unwrap()["status"], "later");
        assert!(form(json!({"nameField": "  "})).is_err());
        assert!(form(json!({"nameField": "x", "dateField": "завтра"})).is_err());
    }
}
