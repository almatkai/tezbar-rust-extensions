//! Adds an entry to any Fibery database. Which databases and fields exist comes from the
//! schema of the workspace.
use crate::clock::{self, Now};
use crate::shared::{self, Failure, ACTION, REFRESH, RUN};
use chrono::Utc;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;
use tokio::task::JoinSet;

const TITLE: &str = "Create Fibery Task";
const STORE: &str = "last";
const UNSET: &str = "__unset";
const OPTIONS: usize = 100;

struct Service {
    origin: String,
    token: String,
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let route = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &route {
        if let Some(reply) = shared::common(ctx, verb, data).await {
            return reply;
        }
    }
    let service = match Service::read(payload) {
        Ok(service) => service,
        Err(problem) => {
            *state = json!({});
            let text = format!("{problem}\n\nFibery creates tokens in the workspace menu, under API Tokens.");
            return Ok(shared::setup(state, TITLE, &text, None));
        }
    };
    match (op, route) {
        (RUN, _) => open(ctx, &service, state).await,
        // The form and a saved task stay as they are; only failed screens are tried again.
        (REFRESH, _) if state["ready"] != true => open(ctx, &service, state).await,
        (ACTION, Some((verb, _))) => match verb.as_str() {
            "save" => save(ctx, &service, payload, state).await,
            "database" => {
                select(state, shared::changed(payload));
                let problem = load_options(&service, state).await;
                Ok(draw(state, problem))
            }
            "fields" => {
                enable(state, &shared::picked(payload, "value"));
                let problem = load_options(&service, state).await;
                Ok(draw(state, problem))
            }
            _ => open(ctx, &service, state).await,
        },
        _ => Ok(sdk::unchanged()),
    }
}

// ---------------------------------------------------------------- service

fn workspace(raw: &str) -> Result<String, String> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Err("Add your Fibery workspace in the extension settings, for example acme.".into());
    }
    let address = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let wrong = "The workspace in the extension settings has to be a name such as acme, or an address such as https://acme.fibery.io.";
    let url = url::Url::parse(&address).map_err(|_| wrong)?;
    let host = url.host_str().unwrap_or_default();
    let host = if host.contains('.') { host.to_owned() } else { format!("{host}.fibery.io") };
    let name = host.strip_suffix(".fibery.io").unwrap_or_default();
    if url.scheme() != "https" || name.is_empty() || !url.username().is_empty() || url.port().is_some() {
        return Err(wrong.into());
    }
    Ok(format!("https://{host}"))
}

impl Service {
    fn read(payload: &Value) -> Result<Self, String> {
        let origin = workspace(&shared::pref(payload, "workspace"))?;
        Ok(Self { origin, token: shared::key(payload, "apiToken", "Fibery API token")? })
    }

    fn request(&self, command: &str, args: Value) -> Request {
        let mut body = json!({"command": command});
        if !args.is_null() {
            body["args"] = args;
        }
        Request::post(format!("{}/api/commands", self.origin), body)
            .header("Authorization", format!("Token {}", self.token))
            .limit(24 * 1024 * 1024)
            .timeout(20)
    }

    async fn command(&self, command: &str, args: Value) -> Result<Value, Failure> {
        run(self.request(command, args), self.token.clone()).await
    }
}

async fn run(request: Request, token: String) -> Result<Value, Failure> {
    let mut answer = shared::fetch(request, "Fibery", &[&token]).await.map_err(|mut failure| {
        if failure.status == 404 {
            failure.text = "Fibery does not know this workspace. Check its name in the extension settings.".into();
        }
        failure
    })?;
    if answer["success"] == true {
        return Ok(answer["result"].take());
    }
    let reason = shared::reason(&answer["result"], &[&token])
        .or_else(|| Some(ui::text(&answer["result"], "name").to_owned()).filter(|name| !name.is_empty()))
        .unwrap_or_else(|| "It gave no reason.".into());
    Err(format!("Fibery refused the request: {reason}").into())
}

// ---------------------------------------------------------------- the schema

fn meta<'a>(item: &'a Value, name: &str) -> &'a Value {
    &item["fibery/meta"][format!("fibery/{name}")]
}

fn active(item: &Value) -> bool {
    item["fibery/deleted?"] != true && !ui::text(item, "fibery/name").to_ascii_lowercase().ends_with("_deleted")
}

fn needs_input(field: &Value) -> bool {
    *meta(field, "required?") == true && meta(field, "default-value").is_null()
}

/// The part of `Space/Field Name` after the space, in lower case.
fn short(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_lowercase()
}

/// How likely a text field holds the name of an entry. The best has the lowest number.
fn rank(field: &Value) -> u8 {
    let name = short(ui::text(field, "fibery/name"));
    match name.as_str() {
        _ if *meta(field, "name?") == true => 0,
        "name" => 1,
        "title" => 2,
        _ if name.contains("name") => 3,
        _ if name.contains("title") => 4,
        _ => 5,
    }
}

fn plain_text(field: &Value) -> bool {
    field["fibery/type"] == "fibery/text" && *meta(field, "collection?") != true
}

fn fields_of(kind: &Value) -> impl Iterator<Item = &Value> {
    shared::list(&kind["fibery/fields"]).iter().filter(|field| active(field))
}

/// The field that names an entry of `kind` when it is offered as a choice.
fn label_field(kind: &Value) -> Option<String> {
    let mut texts: Vec<&Value> = fields_of(kind).filter(|field| plain_text(field)).collect();
    texts.sort_by_key(|field| (rank(field), ui::text(field, "fibery/name")));
    let is_enum = *meta(kind, "enum?") == true;
    let named = texts.iter().find(|field| is_enum && field["fibery/name"] == "enum/name").or(texts.first())?;
    Some(ui::text(named, "fibery/name").to_owned())
}

/// Databases that can take a new entry, with the fields a form can offer.
fn databases(schema: &Value) -> Vec<Value> {
    let kinds: Vec<&Value> = shared::list(&schema["fibery/types"]).iter().filter(|kind| active(kind)).collect();
    let by_name: HashMap<&str, &Value> = kinds.iter().map(|kind| (ui::text(kind, "fibery/name"), *kind)).collect();
    let mut found: Vec<Value> = kinds
        .iter()
        .filter(|kind| *meta(kind, "domain?") == true && *meta(kind, "platform?") != true && *meta(kind, "primitive?") != true)
        .filter_map(|kind| database(kind, &by_name))
        .collect();
    found.sort_by_key(|database| ui::text(database, "name").to_lowercase());
    found
}

fn database(kind: &Value, by_name: &HashMap<&str, &Value>) -> Option<Value> {
    let writable: Vec<&Value> = fields_of(kind)
        .filter(|field| *meta(field, "readonly?") != true && *meta(field, "entity-component?") != true)
        .filter(|field| !ui::text(field, "fibery/name").starts_with("fibery/"))
        .collect();
    let named = writable.iter().filter(|field| plain_text(field) && short(ui::text(field, "fibery/name")) == "name");
    let title = ui::text(named.min_by_key(|field| rank(field))?, "fibery/name");
    let mut fields = vec![];
    for field in writable {
        let name = ui::text(field, "fibery/name");
        if name == title {
            continue;
        }
        match describe(field, by_name) {
            Some(known) => fields.push(known),
            // Without this field Fibery would refuse the entry, and the form cannot offer it.
            None if needs_input(field) => return None,
            None => {}
        }
    }
    name_fields(&mut fields);
    Some(json!({"name": ui::text(kind, "fibery/name"), "title": title, "fields": fields}))
}

fn describe(field: &Value, by_name: &HashMap<&str, &Value>) -> Option<Value> {
    let kind = ui::text(field, "fibery/type");
    let many = *meta(field, "collection?") == true;
    let simple = match kind {
        "fibery/text" | "fibery/emoji" => "text",
        "fibery/int" => "integer",
        "fibery/decimal" => "decimal",
        "fibery/bool" => "boolean",
        "fibery/date" => "date",
        "fibery/date-time" => "date-time",
        "fibery/location" => "location",
        _ => "",
    };
    let mut known = json!({"name": field["fibery/name"], "required": needs_input(field)});
    if !simple.is_empty() && !many {
        known["kind"] = json!(simple);
        return Some(known);
    }
    known["kind"] = json!(if many { "many" } else { "one" });
    known["target"] = json!(kind);
    known["labelField"] = json!(label_field(by_name.get(kind)?)?);
    Some(known)
}

/// Every field gets a label of its own, because the picker shows and returns labels.
fn name_fields(fields: &mut [Value]) {
    let mut used: Vec<String> = vec![];
    for field in fields {
        let full = ui::text(field, "name").to_owned();
        let name = full.rsplit('/').next().unwrap_or(&full);
        let mut letters = name.chars();
        // A comma would split the picker's text into two labels.
        let label: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
        let label = numbered(label.replace(',', " "), &used);
        field["label"] = json!(label);
        used.push(label);
    }
}

fn numbered(label: String, used: &[String]) -> String {
    let mut candidate = label.clone();
    let mut number = 2;
    while used.contains(&candidate) {
        candidate = format!("{label} ({number})");
        number += 1;
    }
    candidate
}

// ---------------------------------------------------------------- the form

async fn open(ctx: &ExtensionContext, service: &Service, state: &mut Value) -> CoreResult {
    *state = json!({});
    let schema = match service.command("fibery.schema/query", Value::Null).await {
        Ok(schema) => schema,
        Err(failure) => return Ok(shared::failed(state, TITLE, &failure.text, false)),
    };
    let found = databases(&schema);
    if found.is_empty() {
        let text = "This workspace has no database that can take a new entry. It needs a Name field you may write to.";
        return Ok(shared::failed(state, TITLE, text, false));
    }
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let last = ui::text(&saved, "database").to_owned();
    let first = ui::text(&found[0], "name").to_owned();
    let chosen = if found.iter().any(|database| database["name"] == last.as_str()) { last } else { first };
    *state = json!({"ready": true, "databases": found});
    select(state, &chosen);
    let problem = load_options(service, state).await;
    Ok(draw(state, problem))
}

fn current(state: &Value) -> &Value {
    let wanted = &state["database"];
    shared::list(&state["databases"]).iter().find(|database| database["name"] == *wanted).unwrap_or(&Value::Null)
}

fn select(state: &mut Value, name: &str) {
    if shared::list(&state["databases"]).iter().any(|database| database["name"] == name) {
        state["database"] = json!(name);
        state["options"] = json!({});
        enable(state, &[]);
    }
}

/// Fields that Fibery requires are always part of the form.
fn enable(state: &mut Value, labels: &[String]) {
    let fields = shared::list(&current(state)["fields"]);
    let on: Vec<&Value> = fields
        .iter()
        .filter(|field| field["required"] == true || labels.iter().any(|label| field["label"] == label.as_str()))
        .map(|field| &field["label"])
        .collect();
    state["enabled"] = json!(on);
}

fn enabled(state: &Value) -> Vec<Value> {
    let on = shared::list(&state["enabled"]);
    shared::list(&current(state)["fields"]).iter().filter(|field| on.contains(&field["label"])).cloned().collect()
}

/// Loads the choices of linked fields that are new in the form. Returns what went wrong.
async fn load_options(service: &Service, state: &mut Value) -> Option<String> {
    let mut running = JoinSet::new();
    for field in enabled(state) {
        let name = ui::text(&field, "name").to_owned();
        if field["target"].is_null() || !state["options"][&name].is_null() {
            continue;
        }
        let label_field = field["labelField"].clone();
        let query = json!({"query": {
            "q/from": field["target"],
            "q/select": ["fibery/id", label_field],
            "q/order-by": [[[label_field], "q/asc"]],
            "q/limit": OPTIONS,
        }});
        let request = run(service.request("fibery.entity/query", query), service.token.clone());
        running.spawn(async move { (name, field, request.await) });
    }
    let mut problem = None;
    while let Some(done) = running.join_next().await {
        let Ok((name, field, answer)) = done else { continue };
        match answer {
            Ok(entries) => state["options"][&name] = json!(choices(&entries, ui::text(&field, "labelField"))),
            Err(failure) => problem = Some(format!("{} has no choices yet. {}", ui::text(&field, "label"), failure.text)),
        }
    }
    problem
}

fn choices(entries: &Value, label_field: &str) -> Vec<Value> {
    let mut used = vec![];
    for entry in shared::list(entries) {
        let id = ui::text(entry, "fibery/id");
        let title = shared::shorten(&shared::plain(&entry[label_field]).replace(',', " "), 200);
        if !id.is_empty() && !title.is_empty() {
            used.push((id, numbered(title, &used.iter().map(|(_, title)| title).cloned().collect::<Vec<String>>())));
        }
    }
    used.into_iter().map(|(id, title)| json!({"id": id, "title": title})).collect()
}

/// The app keeps typed values per field id, so an id names its database too.
fn field_id(state: &Value, field: &Value) -> String {
    format!("additional:{}:{}", ui::text(state, "database"), ui::text(field, "name"))
}

fn draw(state: &mut Value, problem: Option<String>) -> Value {
    let mut view = View::default();
    view.submit("Save Task", "save", Value::Null);
    view.action("Refresh Fibery Schema", "refresh", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let list: Vec<(String, String)> = shared::list(&state["databases"])
        .iter()
        .map(|database| ui::text(database, "name"))
        .map(|name| (name.to_owned(), name.replace('/', " › ")))
        .collect();
    let on_database = view.callback("database", Value::Null);
    let mut fields = vec![
        shared::required(shared::input("Form.TextField", "title", "Task Name", "", "What needs to be done?")),
        shared::choice("database", "Database", ui::text(state, "database"), Some(&on_database), &list),
    ];
    let labels: Vec<String> =
        shared::list(&current(state)["fields"]).iter().map(|field| ui::text(field, "label").to_owned()).collect();
    if !labels.is_empty() {
        let mut picker = shared::tags("enabledFields", "Additional Fields", &[], &labels);
        picker["props"]["value"] = state["enabled"].clone();
        picker["props"]["actionId"] = json!(view.callback("fields", Value::Null));
        fields.push(shared::info(picker, "Choose what else to fill in. Required fields stay in the form."));
    }
    for field in enabled(state) {
        fields.push(draw_field(state, &field));
    }
    let reply = view.finish(state, TITLE, node("Form", json!({}), fields));
    match problem {
        Some(problem) => shared::with_toast(reply, false, &problem),
        None => reply,
    }
}

fn draw_field(state: &Value, field: &Value) -> Value {
    let (id, title) = (field_id(state, field), ui::text(field, "label"));
    let options = shared::list(&state["options"][ui::text(field, "name")]);
    let mut node = match ui::text(field, "kind") {
        "boolean" => {
            shared::choice(&id, title, UNSET, None, &shared::options([(UNSET, "Not Set"), ("true", "Yes"), ("false", "No")]))
        }
        "date" => shared::input("Form.DatePicker", &id, title, "", "2026-03-05"),
        "date-time" => shared::input("Form.DatePicker", &id, title, "", "2026-03-05 14:30"),
        "one" => {
            let mut list = shared::options([(UNSET, "Not Set")]);
            list.extend(options.iter().map(|o| (ui::text(o, "id").to_owned(), ui::text(o, "title").to_owned())));
            shared::choice(&id, title, UNSET, None, &list)
        }
        "many" => {
            let names: Vec<String> = options.iter().map(|o| ui::text(o, "title").to_owned()).collect();
            shared::tags(&id, title, &[], &names)
        }
        "integer" | "decimal" => shared::input("Form.TextField", &id, title, "", "A number"),
        "location" => shared::input("Form.TextField", &id, title, "", "An address"),
        _ => shared::input("Form.TextField", &id, title, "", ""),
    };
    let mut hints = vec![];
    if field["required"] == true {
        hints.push("Fibery requires this field.");
    }
    if options.len() >= OPTIONS {
        hints.push("Only the first 100 choices are listed.");
    }
    if !hints.is_empty() {
        node = shared::info(node, &hints.join(" "));
    }
    node
}

// ---------------------------------------------------------------- saving

/// The value for Fibery, or `None` when the field was left empty.
fn read_field(field: &Value, raw: &str, now: &Now) -> Result<Option<Value>, String> {
    let (label, raw) = (ui::text(field, "label"), raw.trim());
    if raw.is_empty() || raw == UNSET {
        return Ok(None);
    }
    Ok(Some(match ui::text(field, "kind") {
        "integer" => json!(raw.parse::<i64>().map_err(|_| format!("{label} has to be a whole number"))?),
        // Fibery takes decimals as text, so no digit is lost.
        "decimal" => {
            let digits = raw.replace(',', ".");
            digits.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| format!("{label} has to be a number"))?;
            json!(digits)
        }
        "boolean" => json!(raw == "true"),
        "location" => json!({"fullAddress": raw}),
        "one" => json!({"fibery/id": raw}),
        "date" => {
            let (day, _) = clock::typed(raw, now.zone).ok_or_else(|| format!("{label} has to be a date such as 2026-03-05"))?;
            json!(day.format("%Y-%m-%d").to_string())
        }
        "date-time" => {
            let (at, _) = clock::typed(raw, now.zone)
                .ok_or_else(|| format!("{label} has to be a date and time such as 2026-03-05 14:30"))?;
            json!(clock::at(now.zone, at).with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%S.000Z").to_string())
        }
        _ => json!(raw),
    }))
}

async fn save(ctx: &ExtensionContext, service: &Service, payload: &Value, state: &mut Value) -> CoreResult {
    let title = shared::typed(payload, "title");
    if title.is_empty() {
        return Err("Enter a name for the task".into());
    }
    let now = Now::read();
    let (mut entity, mut links) = (Map::new(), vec![]);
    for field in enabled(state) {
        let (name, id) = (ui::text(&field, "name").to_owned(), field_id(state, &field));
        let filled = if field["kind"] == "many" {
            let names = shared::picked(payload, &id);
            let options = shared::list(&state["options"][&name]);
            let items: Vec<Value> = options
                .iter()
                .filter(|option| names.iter().any(|name| option["title"] == name.as_str()))
                .map(|option| json!({"fibery/id": option["id"]}))
                .collect();
            let filled = !items.is_empty();
            if filled {
                links.push((name, field["label"].clone(), items));
            }
            filled
        } else {
            match read_field(&field, &shared::typed(payload, &id), &now)? {
                Some(value) => entity.insert(name, value).is_none(),
                None => false,
            }
        };
        if field["required"] == true && !filled {
            return Err(format!("{} is required", ui::text(&field, "label")));
        }
    }
    let database = ui::text(state, "database").to_owned();
    entity.insert(ui::text(current(state), "title").to_owned(), json!(title));
    let created = service
        .command("fibery.entity/create", json!({"type": database, "entity": entity}))
        .await
        .map_err(|failure| failure.notice())?;

    // The task exists from here on. Whatever fails now is told on the last screen, because an
    // error would leave the form open and invite a second copy.
    let mut warnings = vec![];
    let id = ui::text(&created, "fibery/id");
    for (field, label, items) in links {
        let args = json!({"type": database, "field": field, "entity": {"fibery/id": id}, "items": items});
        let result = if id.is_empty() {
            Err("Fibery did not say which entry it created.".to_owned())
        } else {
            service.command("fibery.entity/add-collection-items", args).await.map(|_| ()).map_err(|failure| failure.text)
        };
        if let Err(reason) = result {
            warnings.push(format!("- {} could not be filled in. {}", ui::text(&json!({"l": label}), "l"), reason));
        }
    }
    let place = database.replace('/', " › ");
    let _ = sdk::update_store(ctx, STORE, move |saved| {
        saved["database"] = json!(database);
        Ok(())
    })
    .await;
    *state = json!({"ready": true});
    let mut text = format!("# Task saved\n\n**{}** is in {}.", ui::escape_markdown(&title), ui::escape_markdown(&place));
    let heading = if warnings.is_empty() { "Task saved to Fibery" } else { "Task saved, with something missing" };
    if !warnings.is_empty() {
        text.push_str(&format!("\n\n## Finish this in Fibery\n\n{}", ui::escape_markdown(&warnings.join("\n"))));
    }
    let actions = [("Add Another Task", "again", Value::Null), ("Open Fibery", "open", json!(service.origin))];
    Ok(shared::done(state, heading, &text, &actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, kind: &str, meta: Value) -> Value {
        json!({"fibery/name": name, "fibery/type": kind, "fibery/meta": meta})
    }

    fn schema() -> Value {
        json!({"fibery/types": [
            {"fibery/name": "Work/Task", "fibery/meta": {"fibery/domain?": true}, "fibery/fields": [
                field("Work/name", "fibery/text", json!({"fibery/name?": true})),
                field("Work/due", "fibery/date", json!({"fibery/required?": true})),
                field("Extra/due", "fibery/date-time", json!({})),
                field("Work/State", "workflow/state", json!({"fibery/required?": true, "fibery/default-value": "x"})),
                field("Work/People", "fibery/user", json!({"fibery/collection?": true})),
                field("Work/Created", "fibery/date", json!({"fibery/readonly?": true})),
                field("Work/Old_deleted", "fibery/text", json!({})),
                field("fibery/id", "fibery/uuid", json!({})),
                field("Work/File", "fibery/file", json!({})),
            ]},
            {"fibery/name": "Work/Locked", "fibery/meta": {"fibery/domain?": true}, "fibery/fields": [
                field("Work/Name", "fibery/text", json!({})),
                field("Work/Must", "fibery/file", json!({"fibery/required?": true})),
            ]},
            {"fibery/name": "Work/Nameless", "fibery/meta": {"fibery/domain?": true}, "fibery/fields": [
                field("Work/Title", "fibery/text", json!({})),
            ]},
            {"fibery/name": "workflow/state", "fibery/meta": {"fibery/enum?": true}, "fibery/fields": [
                field("a/Name", "fibery/text", json!({})), field("enum/name", "fibery/text", json!({})),
            ]},
            {"fibery/name": "fibery/user", "fibery/meta": {}, "fibery/fields": [
                field("user/email", "fibery/text", json!({})), field("user/name", "fibery/text", json!({})),
            ]},
            {"fibery/name": "Work/Gone", "fibery/deleted?": true, "fibery/meta": {"fibery/domain?": true}, "fibery/fields": []},
        ]})
    }

    #[test]
    fn only_databases_a_form_can_fill_are_offered() {
        let found = databases(&schema());
        assert_eq!(found.len(), 1);
        assert_eq!((&found[0]["name"], &found[0]["title"]), (&json!("Work/Task"), &json!("Work/name")));
        let fields: Vec<_> = shared::list(&found[0]["fields"])
            .iter()
            .map(|f| (ui::text(f, "label"), ui::text(f, "kind"), ui::text(f, "labelField"), f["required"] == true))
            .collect();
        assert_eq!(fields, [
            ("Due", "date", "", true),
            ("Due (2)", "date-time", "", false),
            ("State", "one", "enum/name", false),
            ("People", "many", "user/name", false),
        ]);
        assert!(databases(&json!({"fibery/types": "odd"})).is_empty());
    }

    #[test]
    fn required_fields_cannot_be_removed() {
        let mut state = json!({"databases": databases(&schema())});
        select(&mut state, "Work/Task");
        assert_eq!(state["enabled"], json!(["Due"]));
        enable(&mut state, &["People".into(), "Unknown".into()]);
        assert_eq!(state["enabled"], json!(["Due", "People"]));
        select(&mut state, "Other/Database");
        assert_eq!(state["database"], "Work/Task");
    }

    #[test]
    fn values_are_checked_before_they_are_sent() {
        let now = Now { utc: Utc::now(), zone: chrono_tz::Tz::Europe__Berlin };
        let read = |kind: &str, raw: &str| read_field(&json!({"label": "Field", "kind": kind}), raw, &now);
        assert_eq!(read("integer", " 42 "), Ok(Some(json!(42))));
        assert!(read("integer", "4.2").unwrap_err().contains("whole number"));
        assert_eq!(read("decimal", "1,50"), Ok(Some(json!("1.50"))));
        assert!(read("decimal", "inf").is_err() && read("decimal", "пять").is_err());
        assert_eq!(read("date", "2026-07-01"), Ok(Some(json!("2026-07-01"))));
        assert_eq!(read("date-time", "2026-07-01 12:00"), Ok(Some(json!("2026-07-01T10:00:00.000Z"))));
        assert!(read("date", "soon").is_err());
        assert_eq!(read("boolean", UNSET), Ok(None));
        assert_eq!(read("text", "  "), Ok(None));
        assert_eq!(read("location", "Абая 1"), Ok(Some(json!({"fullAddress": "Абая 1"}))));
    }

    #[test]
    fn a_workspace_is_a_name_or_an_address() {
        for good in ["acme", "acme.fibery.io", "https://acme.fibery.io/Work/Task-1", " https://acme/ "] {
            assert_eq!(workspace(good).as_deref(), Ok("https://acme.fibery.io"), "{good}");
        }
        for bad in ["", "http://acme.fibery.io", "acme.example.com", "fibery.io", "https://u:p@acme.fibery.io", "a b", "https://acme.fibery.io:99"] {
            assert!(workspace(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn equal_choices_stay_apart() {
        let entries = json!([{"fibery/id": "1", "n": "A, B"}, {"fibery/id": "2", "n": "A, B"}, {"fibery/id": "3"}, {"n": "x"}]);
        assert_eq!(choices(&entries, "n"), [json!({"id": "1", "title": "A B"}), json!({"id": "2", "title": "A B (2)"})]);
    }
}
