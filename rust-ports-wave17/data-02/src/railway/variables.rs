//! The variables of a service. Their values are secrets: they stay in memory, and the list shows
//! them only when asked to.
use super::api::{Place, Rail};
use crate::kit::{self, array, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const QUERY: &str = "query serviceVariables($projectId: String!, $environmentId: String!, $serviceId: String!) { \
     userVariables: variables(projectId: $projectId, environmentId: $environmentId, serviceId: $serviceId, unrendered: true) \
     deploymentVariables: variablesForServiceDeployment(projectId: $projectId, environmentId: $environmentId, serviceId: $serviceId) \
     environment(id: $environmentId, projectId: $projectId) { variables(first: 10000) { edges { node { name serviceId isSealed } } } } }";
const UPSERT: &str = "mutation variableCollectionUpsert($input: VariableCollectionUpsertInput!) { variableCollectionUpsert(input: $input) }";
const DELETE: &str = "mutation variableDelete($input: VariableDeleteInput!) { variableDelete(input: $input) }";
/// Railway sets these itself; they cannot be changed.
const PROVIDED: &str = "RAILWAY_";

pub async fn load(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    let place = Place::of(screen);
    screen["rows"] = json!(arrange(&rail.ask(QUERY, place.scope()).await?, &place.service));
    Ok(())
}

/// `raw` is what was written, `value` what the service sees.
fn arrange(data: &Value, service: &str) -> Vec<Value> {
    let known = super::api::nodes(&data["environment"]["variables"]);
    let sealed = |name: &str| known.iter().any(|one| one["name"] == name && one["serviceId"] == service && one["isSealed"] == true);
    let (user, seen) = (&data["userVariables"], &data["deploymentVariables"]);
    let own = user.as_object().into_iter().flatten().filter(|(name, raw)| !name.starts_with(PROVIDED) && (raw.is_string() || sealed(name)));
    let given = seen.as_object().into_iter().flatten().filter(|(name, value)| name.starts_with(PROVIDED) && value.is_string());
    let mut rows: Vec<Value> = own.map(|(name, raw)| json!({"name": name, "raw": raw, "value": seen[name], "sealed": sealed(name), "provided": false})).collect();
    rows.extend(given.map(|(name, value)| json!({"name": name, "raw": null, "value": value, "sealed": false, "provided": true})));
    rows.sort_by_cached_key(|row| (row["provided"] == true, text(row, "name").to_lowercase()));
    rows
}

fn is_reference(row: &Value) -> bool {
    row["raw"].is_string() && row["value"].is_string() && row["raw"] != row["value"]
}

/// One line of an env file. Values that such a file would misread are quoted.
fn pair(row: &Value) -> String {
    let name = text(row, "name");
    match row["value"].as_str() {
        None => format!("# {name} is sealed; its value cannot be read"),
        Some(value) if value.contains(|c: char| c.is_whitespace() || "#\"'\\".contains(c)) => format!("{name}={}", json!(value)),
        Some(value) => format!("{name}={value}"),
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (place, all, shown) = (Place::of(screen), array(&screen["rows"]), screen["values"] == "shown");
    let (found, hidden) = kit::window(screen, all.iter(), |row| format!("{} {}", text(row, "name"), if shown { text(row, "value") } else { "" }));
    let mut common = vec![view.action("Add Variable", "edit-variable", json!({}))];
    kit::key(view, &["cmd"], "n");
    common.push(view.action(if shown { "Hide Values" } else { "Show Values" }, "values", Value::Null));
    kit::key(view, &["cmd", "shift"], "v");
    if !all.is_empty() {
        common.push(view.action("Copy All as Env File", "copy-variable", json!({"how": "all"})));
    }
    common.push(kit::copy(view, "Copy CLI Command", &place.command("variables", "--kv"), "Copied CLI Command"));
    common.push(view.action("Open in Railway", "open", place.url()));
    kit::key(view, &["cmd"], "o");
    common.push(kit::refresh(view));

    let mut rows = vec![];
    for row in found {
        let (name, sealed, provided) = (text(row, "name"), row["sealed"] == true, row["provided"] == true);
        let mut ids = vec![];
        if row["value"].is_string() {
            ids.push(view.action("Copy Value", "copy-variable", json!({"how": "value", "name": name})));
            ids.push(view.action("Copy as KEY=VALUE", "copy-variable", json!({"how": "pair", "name": name})));
        }
        if is_reference(row) {
            ids.push(view.action("Copy Reference", "copy-variable", json!({"how": "reference", "name": name})));
        }
        if !provided {
            if !sealed {
                ids.push(view.action("Edit Variable", "edit-variable", json!({"name": name})));
                kit::key(view, &["cmd"], "e");
            }
            ids.push(kit::danger(view, "Delete Variable", "delete-variable", json!({"name": name})));
        }
        ids.extend(common.iter().cloned());
        let subtitle = match (sealed, shown) {
            (true, _) => "Sealed",
            (_, false) => "••••••••",
            _ => text(row, "value"),
        };
        let accessories = match (sealed, is_reference(row)) {
            (true, _) => vec![kit::tag("Sealed", "orange")],
            (_, true) => vec![kit::tag("Reference", "blue")],
            _ => vec![],
        };
        let icon = kit::icon(if sealed { "lock" } else if provided { "gear" } else { "key" }, "secondary-text");
        let heading = if provided { "Railway Provided" } else { "Service Variables" };
        rows.push((heading.to_owned(), Row { id: name, title: name, subtitle, icon, accessories, actions: ids }.build()));
    }
    let mut children = kit::sections(rows);
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Variables", &format!("{} has no variables in {}", place.service_name, place.environment_name), &common));
    }
    Page::new(format!("{} · Variables", place.service_name), kit::searchable(screen, "Search variables", hidden, children))
}

/// The form, for a new variable or for one of the list.
fn form(screen: &Value, name: &str) -> Value {
    let all = array(&screen["rows"]);
    let names: Vec<&str> = all.iter().filter(|row| row["provided"] != true).map(|row| text(row, "name")).collect();
    let raw = all.iter().find(|row| !name.is_empty() && row["name"] == name).map(|row| text(row, "raw")).unwrap_or_default();
    json!({"kind": "variable", "place": screen["place"], "name": name, "raw": raw, "names": names})
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (place, name) = (Place::of(screen), text(screen, "name"));
    let hint = "Value or a reference like ${{Postgres.DATABASE_URL}}";
    let first = if name.is_empty() { kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "DATABASE_URL"})) } else { kit::describe("Name", name) };
    let fields = vec![
        first,
        kit::field("TextArea", "value", "Value", screen, screen["raw"].clone(), json!({"placeholder": hint})),
        kit::describe("", "${{SERVICE_NAME.VARIABLE}} takes the value of another variable."),
        kit::field("Checkbox", "redeploy", "", screen, json!(true), json!({"label": "Redeploy to apply the change"})),
    ];
    let actions = vec![view.submit(if name.is_empty() { "Add Variable" } else { "Save Variable" }, "save-variable", Value::Null)];
    let title = if name.is_empty() { format!("Add Variable to {}", place.service_name) } else { format!("Edit {name}") };
    Page::new(title, kit::form(fields, actions))
}

/// Anything wrong with the name of a new variable.
fn wrong(name: &str, taken: &[String]) -> Option<&'static str> {
    if name.is_empty() {
        Some("Name is required")
    } else if name.starts_with(PROVIDED) {
        Some("RAILWAY_ variables are provided by Railway")
    } else if taken.iter().any(|known| known == name) {
        Some("This variable already exists")
    } else {
        None
    }
}

pub async fn act(rail: &Rail, ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let place = Place::of(screen);
    let name = text(data, "name");
    match verb {
        "values" => {
            screen["values"] = json!(if screen["values"] == "shown" { "hidden" } else { "shown" });
            Ok(After::Redraw)
        }
        "edit-variable" => Ok(After::Push(form(screen, name))),
        "copy-variable" => copy(ctx, data, screen).await,
        "delete-variable" => {
            if !kit::confirm(ctx, &format!("Delete {name}?"), &format!("The variable will be removed from {}.", place.target()), "Delete").await? {
                return Ok(After::Stay);
            }
            let mut input = place.scope();
            input["name"] = json!(name);
            rail.change(DELETE, json!({"input": input})).await?;
            kit::changed(&format!("Deleted {name}"), place.target())
        }
        _ => save(rail, ctx, payload, screen, &place).await,
    }
}

async fn copy(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let all = array(&screen["rows"]);
    let row = all.iter().find(|row| row["name"] == data["name"]);
    let (copied, said) = match (text(data, "how"), row) {
        ("all", _) => (all.iter().map(pair).collect::<Vec<_>>().join("\n"), "Copied All Variables".to_owned()),
        ("value", Some(row)) => (text(row, "value").to_owned(), format!("Copied {}", text(row, "name"))),
        ("reference", Some(row)) => (text(row, "raw").to_owned(), "Copied Reference".into()),
        (_, Some(row)) => (pair(row), format!("Copied {}", text(row, "name"))),
        _ => return Ok(After::Stay),
    };
    ui::copy_text(ctx, &copied, &said).await?;
    Ok(After::Said(said, String::new()))
}

async fn save(rail: &Rail, ctx: &ExtensionContext, payload: &Value, screen: &mut Value, place: &Place) -> Result<After, Fault> {
    let editing = !text(screen, "name").is_empty();
    let name = if editing { text(screen, "name") } else { kit::given(payload, "name") }.to_owned();
    if let Some(problem) = wrong(&name, &kit::strings(&screen["names"])).filter(|_| !editing) {
        return Err(kit::invalid(screen, payload, &[("name", problem.into())]));
    }
    kit::typed(screen, payload);
    let redeploy = kit::ticked(payload, "redeploy");
    let effects: Vec<String> = [(editing, "its current value will be overwritten"), (redeploy, "the service will be redeployed to apply the change")].iter().filter(|(happens, _)| *happens).map(|(_, what)| (*what).into()).collect();
    if !effects.is_empty() {
        let button = if redeploy { "Save and Redeploy" } else { "Save" };
        if !kit::confirm(ctx, &format!("Save {name}?"), &format!("In {}, {}.", place.target(), effects.join(" and ")), button).await? {
            return Ok(After::Stay);
        }
    }
    let mut input = place.scope();
    // The value is sent as typed: spaces around it can matter.
    input["variables"] = json!({name.clone(): text(&payload["formValues"], "value")});
    input["skipDeploys"] = json!(!redeploy);
    rail.change(UPSERT, json!({"input": input})).await?;
    kit::done(&format!("Saved {name}"), place.target())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_are_sorted_out() {
        let data = json!({
            "userVariables": {"b": "${{X.Y}}", "A": "1", "seal": null, "gone": null, "RAILWAY_Z": "no"},
            "deploymentVariables": {"b": "два", "A": "1", "RAILWAY_B": "x", "RAILWAY_N": null},
            "environment": {"variables": {"edges": [{"node": {"name": "seal", "serviceId": "s", "isSealed": true}}, {"node": {"name": "A", "serviceId": "other", "isSealed": true}}]}},
        });
        let rows = arrange(&data, "s");
        let names: Vec<&str> = rows.iter().map(|row| text(row, "name")).collect();
        assert_eq!(names, ["A", "b", "seal", "RAILWAY_B"]);
        assert!(is_reference(&rows[1]) && !is_reference(&rows[0]) && rows[2]["sealed"] == true && rows[0]["sealed"] == false);
        assert!(arrange(&Value::Null, "s").is_empty());
    }

    #[test]
    fn env_files_quote_what_they_must() {
        let of = |value: Value| pair(&json!({"name": "K", "value": value}));
        assert_eq!([of(json!("abc=1")), of(json!("два слова")), of(json!("a\n\"b\"")), of(json!("")), of(Value::Null)], ["K=abc=1", "K=\"два слова\"", "K=\"a\\n\\\"b\\\"\"", "K=", "# K is sealed; its value cannot be read"]);
    }

    #[test]
    fn names_are_checked() {
        let taken = ["A".to_owned()];
        assert_eq!([wrong("", &taken), wrong("RAILWAY_X", &taken), wrong("A", &taken), wrong("a", &taken)].map(|problem| problem.is_some()), [true, true, true, false]);
    }
}
