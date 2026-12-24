//! DeepL API Usage: characters used by one or more DeepL keys. The keys are kept encrypted.
use crate::{secrets, shared::{self, array, list, ACT, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const FILE: &str = "keys";
const DETAIL: &str = "Detail";

/// Free and paid keys belong to different servers; free ones end in ":fx".
fn server(key: &str) -> &'static str {
    if key.ends_with(":fx") { "api-free.deepl.com" } else { "api.deepl.com" }
}

async fn fetch(key: &str) -> Result<Value, String> {
    let reply = web::Request::get(format!("https://{}/v2/usage", server(key)))
        .header("Authorization", format!("DeepL-Auth-Key {key}"))
        .send()
        .await?;
    if matches!(reply.status, 401 | 403) {
        return Err("DeepL does not accept this API key".into());
    }
    let reply = reply.success()?.json()?;
    match (reply["character_count"].as_u64(), reply["character_limit"].as_u64()) {
        (Some(used), Some(total)) => Ok(json!({"used": used, "total": total})),
        _ => Err("DeepL sent no usage for this key".into()),
    }
}

fn percent(usage: &Value) -> String {
    match (usage["used"].as_f64(), usage["total"].as_f64()) {
        (Some(used), Some(total)) if total > 0.0 => format!("{:.2}%", used / total * 100.0),
        _ => "–".into(),
    }
}

fn number(value: &Value) -> String {
    value.as_u64().map_or("unknown".into(), shared::grouped)
}

async fn records(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    Ok(list(&secrets::load(ctx, FILE).await?["records"]).to_vec())
}

/// Asks for the usage of every key at once. Returns the titles of the keys that failed and why.
async fn refresh(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    let mut jobs = tokio::task::JoinSet::new();
    for record in records(ctx).await? {
        jobs.spawn(async move { (record["id"].clone(), ui::text(&record, "title").to_owned(), fetch(ui::text(&record, "apiKey")).await) });
    }
    let (mut found, mut failed) = (vec![], vec![]);
    while let Some(done) = jobs.join_next().await {
        let (id, title, usage) = done.map_err(|_| "Checking the usage was interrupted")?;
        match usage {
            Ok(usage) => found.push((id, usage)),
            Err(error) => failed.push(format!("{title}: {error}")),
        }
    }
    if !found.is_empty() {
        secrets::update(ctx, FILE, move |data| {
            for record in array(data, "records") {
                if let Some((_, usage)) = found.iter().find(|(id, _)| *id == record["id"]) {
                    record["usage"] = usage.clone();
                }
            }
            Ok(())
        })
        .await?;
    }
    failed.sort();
    Ok(failed)
}

fn row(view: &mut View, record: &Value) -> Value {
    let id = ui::text(record, "id");
    let used = record["inUse"] == true;
    let details = view.action("View Details", "details", id);
    let mark = view.action(if used { "Mark as Unused" } else { "Mark as in Use" }, "mark", json!({"id": id, "inUse": !used}));
    let modify = view.action("Modify Record", "edit", id);
    shared::shortcut(view, &modify, false, "e");
    let add = view.action("Add Record", "edit", "");
    shared::shortcut(view, &add, false, "n");
    let delete = view.action("Delete Record", "delete", id);
    shared::shortcut(view, &delete, false, "x");
    let refresh = view.action("Refresh Usage", "refresh", Value::Null);
    shared::shortcut(view, &refresh, false, "r");
    let mut row = ui::list_item(id, ui::text(record, "title"), "", None, vec![details, mark, modify, add, delete, refresh]);
    let usage = &record["usage"];
    row["props"]["accessories"] = json!([
        {"text": format!("used: {}", number(&usage["used"]))},
        {"text": format!("total: {}", number(&usage["total"]))},
        {"text": percent(usage)},
    ]);
    row
}

fn list_view(state: &mut Value, records: &[Value]) -> Value {
    let mut view = View::default();
    let mut body = vec![];
    for (title, used) in [("Keys in Use", true), ("Unused Keys", false)] {
        let rows: Vec<_> = records.iter().filter(|record| (record["inUse"] == true) == used).map(|record| row(&mut view, record)).collect();
        if !rows.is_empty() {
            body.push(ui::section(title, rows));
        }
    }
    if body.is_empty() {
        let add = view.action("Add Record", "edit", "");
        body.push(shared::empty("No keys yet", "Add a DeepL API key to see how many characters it has used.", &[add]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search keys"}), body);
    shared::finish(view, state, "DeepL API Usage", root)
}

/// Shown when the saved keys cannot be read, so that a damaged file does not block the command.
fn damaged_view(state: &mut Value, error: &str) -> Value {
    let mut view = View::default();
    let reset = view.action("Start Over", "reset", Value::Null);
    let body = vec![shared::empty("The saved keys cannot be read", error, &[reset])];
    let root = ui::node("List", json!({}), body);
    shared::finish(view, state, "DeepL API Usage", root)
}

fn details_view(state: &mut Value, record: &Value) -> Value {
    let mut view = View::default();
    let id = ui::text(record, "id");
    let copy = view.action("Copy API Key", "copy-key", id);
    let mut actions = vec![copy];
    let description = ui::text(record, "description");
    if !description.is_empty() {
        actions.push(view.action("Copy Description", "copy", description));
    }
    let usage = &record["usage"];
    let body = if description.is_empty() { "No description." } else { description };
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(ui::text(record, "title")), shared::paragraphs(body));
    let mut root = shared::detail(&markdown, &actions);
    let facts = vec![
        shared::label(DETAIL, "API key", "Hidden. Use Copy API Key."),
        shared::label(DETAIL, "Plan", if server(ui::text(record, "apiKey")).contains("free") { "DeepL API Free" } else { "DeepL API Pro" }),
        shared::label(DETAIL, "Used characters", &number(&usage["used"])),
        shared::label(DETAIL, "Character limit", &number(&usage["total"])),
        shared::label(DETAIL, "Used", &percent(usage)),
    ];
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::back(&mut view, &mut root);
    shared::finish(view, state, "Record Details", root)
}

fn form_view(state: &mut Value, record: &Value) -> Value {
    let mut view = View::default();
    let new = record["id"].is_null();
    let save = view.submit("Save", "save", record["id"].clone());
    let hint = if new { "DeepL API key" } else { "Leave empty to keep the saved key" };
    let fields = vec![
        shared::field("TextField", "title", "Title", json!({"value": ui::text(record, "title"), "placeholder": "At most 20 characters", "required": true})),
        shared::field("TextArea", "description", "Description", json!({"value": ui::text(record, "description")})),
        shared::field("PasswordField", "apiKey", "API Key", json!({"value": "", "placeholder": hint, "required": new})),
        ui::node("Form.Description", json!({"title": "", "text": "The key and the description are stored encrypted on this computer."}), vec![]),
    ];
    let mut root = shared::form(&[save], fields);
    shared::back(&mut view, &mut root);
    shared::finish(view, state, if new { "Add Record" } else { "Modify Record" }, root)
}

/// Checks the form and the key itself before anything is saved.
async fn save(ctx: &ExtensionContext, id: &Value, form: &Value) -> Result<(), String> {
    let title = ui::clean_line(ui::text(form, "title"), 200);
    if title.is_empty() || title.chars().count() > 20 {
        return Err("Enter a title of 1 to 20 characters".into());
    }
    let description = ui::bounded(ui::text(form, "description"), 10_000);
    let saved = records(ctx).await?;
    let old = saved.iter().find(|record| record["id"] == *id && !id.is_null());
    let typed = ui::text(form, "apiKey").trim();
    let key = if typed.is_empty() { old.map(|record| ui::text(record, "apiKey")).unwrap_or_default() } else { typed }.to_owned();
    if key.is_empty() || key.len() > 200 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("Enter a DeepL API key".into());
    }
    if saved.iter().any(|record| record["id"] != *id && record["apiKey"] == key) {
        return Err("This API key is already in the list".into());
    }
    let usage = fetch(&key).await?;
    let id = id.clone();
    secrets::update(ctx, FILE, move |data| {
        let records = array(data, "records");
        let fresh = json!({"title": title, "description": description, "apiKey": key, "usage": usage});
        match records.iter_mut().find(|record| record["id"] == id && !id.is_null()) {
            Some(record) => {
                for name in ["title", "description", "apiKey", "usage"] {
                    record[name] = fresh[name].clone();
                }
            }
            None => {
                let mut record = fresh;
                record["id"] = json!(shared::new_id());
                record["inUse"] = json!(false);
                records.push(record);
            }
        }
        Ok(())
    })
    .await
}

async fn open(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let failed = refresh(ctx).await?;
    let view = list_view(state, &records(ctx).await?);
    Ok(match failed.as_slice() {
        [] => view,
        [one] => shared::with_toast(view, one, false),
        [first, rest @ ..] => shared::with_toast(view, &format!("{first} (and {} more)", rest.len()), false),
    })
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == RUN {
        *state = json!({});
        if let Err(error) = records(ctx).await {
            return Ok(damaged_view(state, &error));
        }
        return open(ctx, state).await;
    }
    if op != ACT {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    if verb == "reset" {
        let message = "The saved keys cannot be read and are removed from this computer. They keep working at DeepL.";
        if !shared::confirm(ctx, "Start Over", message, "Remove Keys").await? {
            return Ok(sdk::unchanged());
        }
        secrets::remove(ctx, FILE).await?;
        return open(ctx, state).await;
    }
    let all = records(ctx).await?;
    let id = if data.is_object() { data["id"].clone() } else { data.clone() };
    let record = all.iter().find(|record| record["id"] == id && !id.is_null());
    let mut notice = "";
    match (verb.as_str(), record) {
        ("refresh", _) => {
            let view = open(ctx, state).await?;
            return Ok(if view["effects"].is_array() { view } else { shared::with_toast(view, "Usage is up to date", true) });
        }
        ("details", Some(record)) => return Ok(details_view(state, record)),
        ("copy-key", Some(record)) => return ui::copy_text(ctx, ui::text(record, "apiKey"), "API key copied").await,
        ("edit", record) => return Ok(form_view(state, record.unwrap_or(&Value::Null))),
        ("save", _) => {
            save(ctx, &id, &payload["formValues"]).await?;
            notice = "Record saved";
        }
        ("mark", Some(_)) => {
            let used = data["inUse"] == true;
            secrets::update(ctx, FILE, move |data| {
                array(data, "records").iter_mut().filter(|record| record["id"] == id).for_each(|record| record["inUse"] = json!(used));
                Ok(())
            })
            .await?;
            notice = if used { "Marked as in use" } else { "Marked as unused" };
        }
        ("delete", Some(record)) => {
            let message = format!("\"{}\" and its key are removed from this computer. The key keeps working at DeepL.", ui::text(record, "title"));
            if !shared::confirm(ctx, "Delete Record", &message, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            secrets::update(ctx, FILE, move |data| {
                array(data, "records").retain(|record| record["id"] != id);
                Ok(())
            })
            .await?;
            notice = "Record deleted";
        }
        _ => {}
    }
    let view = list_view(state, &records(ctx).await?);
    Ok(if notice.is_empty() { view } else { shared::with_toast(view, notice, true) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_is_readable() {
        assert_eq!(percent(&json!({"used": 125_000, "total": 500_000})), "25.00%");
        for odd in [json!({"used": 1, "total": 0}), json!({"used": "x"}), Value::Null] {
            assert_eq!(percent(&odd), "–");
        }
        assert_eq!((number(&json!(500_000)), number(&Value::Null)), ("500,000".into(), "unknown".into()));
    }

    #[test]
    fn free_and_paid_keys_use_their_own_server() {
        assert_eq!((server("abc:fx"), server("abc"), server("")), ("api-free.deepl.com", "api.deepl.com", "api.deepl.com"));
    }

    #[test]
    fn no_view_shows_a_key() {
        let record = json!({"id": "1", "title": "дом 😀", "description": "a*b", "apiKey": "synthetic-key:fx", "usage": {}});
        let mut state = json!({});
        let views = [list_view(&mut state, std::slice::from_ref(&record)), details_view(&mut state, &record), form_view(&mut state, &record)];
        assert!(views.iter().all(|view| !view.to_string().contains("synthetic-key")));
    }
}
