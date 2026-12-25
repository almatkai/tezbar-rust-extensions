//! The user's models: a model of xAI with a name, instructions and a temperature of its own.
//!
//! The list has the default model, the user's own ones, and every model the service offers. An own
//! model with the id of a service model takes its place.
use super::api;
use crate::kit::{self, Panel, View, ASIDE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex, OnceLock,
    },
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const OWN: &str = "models";
const LIST: &str = "items";
const SERVICE: &str = "service-models";
pub const DEFAULT: &str = "default";
const FIRST_PROMPT: &str = "You are a helpful assistant.";
/// xAI sends requests for its retired Grok 3 models to this one.
const FIRST_OPTION: &str = "grok-4.3";
/// Until the service has been asked.
const KNOWN: [&str; 2] = ["grok-4.7", FIRST_OPTION];
const HOUR: i64 = 3_600_000;
/// The table of prompts that the original extension offers.
const LIBRARY: &str = "https://raw.githubusercontent.com/awesome-chatgpt-prompts/awesome-chatgpt-prompts-github/awesome-chatgpt-prompts/prompts.csv";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The model of the service.
    pub option: String,
    pub prompt: String,
    pub temperature: String,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn made(id: &str, name: &str, option: &str) -> Model {
    Model { id: id.into(), name: name.into(), option: option.into(), prompt: FIRST_PROMPT.into(), temperature: "1".into(), ..Model::default() }
}

/// "grok-4.20-fast" becomes "Grok 4.20 Fast".
fn title(option: &str) -> String {
    let word = |word: &str| word.chars().next().map(|first| first.to_uppercase().chain(word.chars().skip(1)).collect::<String>());
    option.split('-').filter_map(word).collect::<Vec<_>>().join(" ")
}

fn stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

async fn own(ctx: &ExtensionContext) -> Result<Vec<Model>, String> {
    let rows = kit::read_list(ctx, OWN, LIST).await.map_err(|_| "Your models could not be read")?;
    Ok(rows.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect())
}

/// The names of the service's models, as they were last time.
async fn options(ctx: &ExtensionContext) -> Vec<String> {
    let kept = sdk::read_store(ctx, SERVICE).await.unwrap_or_default();
    let found: Vec<String> = kit::list(&kept["ids"]).iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    if found.is_empty() { KNOWN.map(str::to_owned).to_vec() } else { found }
}

fn joined(own: Vec<Model>, options: &[String]) -> Vec<Model> {
    let mut all = own;
    if !all.iter().any(|model| model.id == DEFAULT) {
        all.push(made(DEFAULT, "Default", FIRST_OPTION));
    }
    all.sort_by(|a, b| (a.id != DEFAULT, !a.pinned, &b.updated_at).cmp(&(b.id != DEFAULT, !b.pinned, &a.updated_at)));
    for option in options {
        if !all.iter().any(|model| model.id == *option) {
            all.push(made(option, &title(option), option));
        }
    }
    all
}

/// All models: the default one, pinned ones, other own ones, then those of the service.
pub async fn all(ctx: &ExtensionContext) -> Result<Vec<Model>, String> {
    Ok(joined(own(ctx).await?, &options(ctx).await))
}

/// The model with this id, or the default one when it is gone.
pub fn find(models: &[Model], id: &str) -> Model {
    models.iter().find(|model| model.id == id).or(models.first()).cloned().unwrap_or_default()
}

// ---- The service's models ----

pub async fn refresh(ctx: &ExtensionContext, key: &str) -> Result<usize, String> {
    let ids = api::models(key).await?;
    let count = ids.len();
    let keep = move |store: &mut Value| {
        *store = json!({"loaded": kit::now(), "ids": ids});
        Ok(())
    };
    sdk::update_store(ctx, SERVICE, keep).await.map_err(|_| "The models could not be saved on this computer")?;
    Ok(count)
}

/// Asks the service in the background when its models were not asked for lately. A failure stays
/// quiet: the known models still work, and "Refresh Models" tells the reason.
pub async fn keep_fresh(ctx: &ExtensionContext, payload: &Value) {
    static TRIED: AtomicI64 = AtomicI64::new(0);
    let now = kit::now();
    let Ok(key) = kit::key(payload, "apiKey", "xAI API key") else { return };
    let loaded = sdk::read_store(ctx, SERVICE).await.unwrap_or_default()["loaded"].as_i64().unwrap_or_default();
    if now.saturating_sub(loaded) < HOUR || now.saturating_sub(TRIED.swap(now, Ordering::SeqCst)) < HOUR / 12 {
        return;
    }
    let own = ctx.clone();
    let _ = ctx.spawn(async move {
        if refresh(&own, &key).await.is_ok() {
            let _ = own.invalidate();
        }
    });
}

// ---- The list ----

pub async fn list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let own = own(ctx).await?;
    let all = joined(own.clone(), &options(ctx).await);
    let (mut view, query) = (View::default(), kit::query(state));
    let (mut pinned, mut others) = (vec![], vec![]);
    for model in all.iter().filter(|model| kit::matches(&query, &[&model.name, &model.option])).take(300) {
        let id = model.id.as_str();
        let changed = own.iter().any(|own| own.id == model.id);
        let mut actions = vec![view.act("Edit Model", "edit", id), view.act("Create Model", "new", Value::Null)];
        if id != DEFAULT {
            actions.push(view.act(if model.pinned { "Unpin Model" } else { "Pin Model" }, "pin", id));
        }
        for (title, verb) in [("Refresh Models", "refresh-models"), ("Export Models", "export"), ("Import Models", "import"), ("Open Settings", "settings")] {
            actions.push(view.act(title, verb, Value::Null));
        }
        if changed {
            actions.push(view.danger("Remove Model", "remove-model", id));
        }
        let mut row = kit::row(id, &kit::line(&model.name), &kit::line(&model.option), "", &[], &actions);
        let facts = [("Model ID", kit::line(&model.option)), ("Temperature", model.temperature.clone()), ("Changed", kit::clip(&model.updated_at, 10))];
        kit::aside(&mut row, &kit::plain(&kit::clip(&model.prompt, 3000)), kit::labels(ASIDE, &facts));
        if model.pinned { pinned.push(row) } else { others.push(row) }
    }
    if pinned.is_empty() && others.is_empty() {
        let actions = [view.act("Create Model", "new", Value::Null)];
        return Ok(kit::notice(state, view, "No Matching Models", "Try another word, or create a model.", &actions));
    }
    let sections = [("Pinned", pinned), ("Models", others)].into_iter().filter(|(_, rows)| !rows.is_empty());
    let sections = sections.map(|(title, rows)| ui::section(title, rows)).collect();
    let props = json!({"searchBarPlaceholder": "Search models", "isShowingDetail": true});
    Ok(kit::finish(state, view, "Models", ui::node("List", props, sections)))
}

// ---- The form ----

/// The screen of the form. `draft` is what it shows; every form has new field ids.
fn form_screen(id: &str, draft: &Model) -> Value {
    json!({"screen": "model", "id": id, "n": kit::now(), "draft": draft})
}

fn draft(state: &Value) -> Model {
    serde_json::from_value(kit::top(state)["draft"].clone()).unwrap_or_default()
}

pub async fn form(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (screen, model) = (kit::top(state), draft(state));
    let n = screen["n"].as_i64().unwrap_or_default();
    let field = |name: &str| format!("{name}-{n}");
    let mut view = View::default();
    let actions = [view.send("Save Model", "save-model", Value::Null), view.send("Use a Library Prompt", "library", Value::Null)];
    let mut options = options(ctx).await;
    if !model.option.is_empty() && !options.contains(&model.option) {
        options.push(model.option.clone());
    }
    let options: Vec<(&str, &str)> = options.iter().map(|id| (id.as_str(), id.as_str())).collect();
    let mut fields = vec![
        kit::field("TextField", &field("name"), "Name", &model.name, "Name your model"),
        kit::field("TextArea", &field("prompt"), "Prompt", &model.prompt, "How Grok should answer"),
        kit::field("TextField", &field("temperature"), "Temperature", &model.temperature, "0 to 2"),
        kit::choice(&field("option"), "Model", &model.option, &options),
        kit::field("TextField", &field("other"), "Other Model ID", "", "Only for a model that is not in the list"),
    ];
    if screen["id"] != DEFAULT {
        fields.push(kit::checkbox(&field("pinned"), "Pinned", "Pin this model", model.pinned));
    }
    let title = if screen["id"] == "" { "Create Model" } else { "Edit Model" };
    Ok(kit::finish(state, view, title, kit::form(&actions, fields)))
}

/// The values of the form as they are.
fn typed(payload: &Value, state: &Value) -> Model {
    let n = kit::top(state)["n"].as_i64().unwrap_or_default();
    let (old, pinned) = (draft(state), &payload["formValues"][format!("pinned-{n}")]);
    let other = kit::entered_line(payload, &format!("other-{n}"));
    Model {
        name: kit::entered_line(payload, &format!("name-{n}")),
        prompt: kit::entered(payload, &format!("prompt-{n}")),
        temperature: kit::entered_line(payload, &format!("temperature-{n}")),
        option: if other.is_empty() { kit::entered_line(payload, &format!("option-{n}")) } else { other },
        pinned: pinned == &json!(true) || pinned == "true",
        ..old
    }
}

fn temperature(text: &str) -> Option<String> {
    let text = text.trim().replace(',', ".");
    text.parse::<f64>().is_ok_and(|n| (0.0..=2.0).contains(&n)).then_some(text)
}

fn submitted(mut model: Model) -> Result<Model, String> {
    if model.name.is_empty() {
        return Err("Give the model a name".into());
    }
    model.temperature = temperature(&model.temperature).ok_or("Temperature must be a number from 0 to 2")?;
    if model.option.is_empty() || !model.option.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Choose a model of xAI, or enter its ID without spaces".into());
    }
    Ok(model)
}

async fn save(ctx: &ExtensionContext, id: &str, model: Model) -> Result<(), String> {
    let id = if id.is_empty() { kit::new_id()? } else { id.to_owned() };
    let created_at = if model.created_at.is_empty() { stamp() } else { model.created_at.clone() };
    let model = Model { id, created_at, updated_at: stamp(), ..model };
    kit::change_list(ctx, OWN, LIST, move |rows| {
        rows.retain(|row| row["id"] != model.id.as_str());
        rows.push(json!(model));
    })
    .await
}

// ---- The prompt library ----

type Prompts = Arc<Vec<(String, String)>>;

/// Name and text of every prompt of the library, which is loaded once.
async fn prompts() -> Result<Prompts, String> {
    static LOADED: OnceLock<Mutex<Option<Prompts>>> = OnceLock::new();
    let loaded = || LOADED.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(known) = loaded().clone() {
        return Ok(known);
    }
    let table = table(&Request::get(LIBRARY).send().await?.success()?.text());
    let rows = table.into_iter().skip(1).filter_map(|row| match row.as_slice() {
        [name, prompt, ..] => Some((kit::line(name), prompt.trim().to_owned())),
        _ => None,
    });
    let found: Vec<_> = rows.filter(|(name, prompt)| !name.is_empty() && !prompt.is_empty() && prompt.len() <= 20_000).take(1000).collect();
    if found.is_empty() {
        return Err("The prompt library is empty or has changed".into());
    }
    let found = Arc::new(found);
    *loaded() = Some(found.clone());
    Ok(found)
}

/// The cells of a CSV text. Quoted cells may hold commas, line breaks and doubled quotes.
fn table(csv: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = csv.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => cell.extend(chars.next()),
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

pub async fn library(state: &mut Value) -> CoreResult {
    let (mut view, query) = (View::default(), kit::query(state));
    let prompts = match prompts().await {
        Ok(prompts) => prompts,
        Err(reason) => {
            let actions = [view.act("Try Again", "again", Value::Null)];
            return Ok(kit::notice(state, view, "The Prompt Library Could Not Be Loaded", &reason, &actions));
        }
    };
    let mut rows = vec![];
    for (at, (name, prompt)) in prompts.iter().enumerate().filter(|(_, (name, prompt))| kit::matches(&query, &[name, prompt])).take(300) {
        let actions = [view.act("Use This Prompt", "use-prompt", at)];
        let mut row = kit::row(&format!("prompt-{at}"), name, "", "", &[], &actions);
        kit::aside(&mut row, &kit::plain(&kit::clip(prompt, 2000)), vec![]);
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Matching Prompts", "Try another word.", &[]));
    }
    Ok(kit::finish(state, view, "Prompt Library", ui::node("List", json!({"searchBarPlaceholder": "Search prompts", "isShowingDetail": true}), rows)))
}

// ---- Files ----

/// Tests write into their own folder.
#[cfg(feature = "fixture-network")]
fn downloads() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS").map(PathBuf::from)
}

#[cfg(not(feature = "fixture-network"))]
fn downloads() -> Option<PathBuf> {
    dirs::download_dir()
}

/// Writes the default model and the user's own ones, by their ids, and returns the file's name.
async fn export(ctx: &ExtensionContext) -> Result<String, String> {
    let models = joined(own(ctx).await?, &[]);
    let models: serde_json::Map<String, Value> = models.into_iter().map(|model| (model.id.clone(), json!(model))).collect();
    let text = serde_json::to_string_pretty(&models).map_err(|_| "The models could not be written")?;
    let folder = downloads().ok_or("Your Downloads folder was not found")?;
    kit::blocking(move || {
        let failed = "The file could not be written to your Downloads folder";
        let name = format!("grok-models-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S%3f"));
        let mut file = std::fs::File::create_new(folder.join(&name)).map_err(|_| failed)?;
        file.write_all(text.as_bytes()).map_err(|_| failed)?;
        Ok(name)
    })
    .await
}

pub fn import_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.send("Import Models", "import-file", Value::Null)];
    let picker = json!({"id": "file", "title": "File", "allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true});
    let fields = vec![ui::node("Form.FilePicker", picker, vec![]), kit::remark("", "A JSON file that was exported from here or from the original extension. It replaces your own models.")];
    kit::finish(state, view, "Import Models", kit::form(&actions, fields))
}

/// Models from an exported file, which is a list or an object by ids.
fn imported(text: &str) -> Result<Vec<Model>, String> {
    let wrong = "This file has no exported models";
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| wrong)?;
    let rows: Vec<&Value> = match &value {
        Value::Array(rows) => rows.iter().collect(),
        Value::Object(rows) => rows.values().collect(),
        _ => vec![],
    };
    let mut models = Vec::<Model>::new();
    for row in rows.into_iter().filter(|row| row.is_object()).take(500) {
        let text = |name: &str| ui::clean_line(ui::text(row, name), 200);
        let option = if text("option").is_empty() { text("id") } else { text("option") };
        // Older files have a number here.
        let degree = row["temperature"].as_str().map_or_else(|| row["temperature"].to_string(), str::to_owned);
        let model = Model {
            id: text("id"),
            name: if text("name").is_empty() { option.clone() } else { text("name") },
            option,
            prompt: ui::bounded(ui::text(row, "prompt"), kit::MAX_TEXT),
            temperature: temperature(&degree).unwrap_or_else(|| "1".into()),
            pinned: row["pinned"] == true,
            created_at: text("created_at"),
            updated_at: text("updated_at"),
        };
        if !model.id.is_empty() && !models.iter().any(|known| known.id == model.id) {
            models.push(model);
        }
    }
    if models.is_empty() { Err(wrong.into()) } else { Ok(models) }
}

async fn import(ctx: &ExtensionContext, payload: &Value) -> Result<Option<usize>, String> {
    let given = &payload["formValues"]["file"];
    let path = given.as_str().or_else(|| given[0].as_str()).filter(|path| !path.is_empty()).ok_or("Choose a file")?;
    let path = PathBuf::from(path);
    let models = kit::blocking(move || {
        let failed = "This file could not be read";
        if std::fs::metadata(&path).map_err(|_| failed)?.len() > 8_000_000 {
            return Err("This file is too large to be a list of models".into());
        }
        imported(&std::fs::read_to_string(&path).map_err(|_| failed)?)
    })
    .await?;
    let count = models.len();
    if !kit::confirm(ctx, &format!("Import {}?", kit::count(count, "model")), "They replace the models you have now. This cannot be undone.", "Import").await? {
        return Ok(None);
    }
    kit::change_list(ctx, OWN, LIST, move |rows| *rows = models.iter().map(|model| json!(model)).collect()).await?;
    Ok(Some(count))
}

/// Does what an action of these screens asks for. The text is a notice for the user.
pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> Result<Option<String>, String> {
    let id = data.as_str().unwrap_or_default();
    match verb {
        "new" => {
            let new = Model { name: String::new(), ..made("", "", FIRST_OPTION) };
            kit::push(state, form_screen("", &new));
        }
        "edit" => {
            let model = find(&all(ctx).await?, id);
            kit::push(state, form_screen(&model.id, &model));
        }
        "save-model" => {
            let model = submitted(typed(payload, state))?;
            let id = ui::text(&kit::top(state), "id").to_owned();
            save(ctx, &id, model).await?;
            kit::pop(state);
            return Ok(Some("Model saved".into()));
        }
        // What is typed in the form stays.
        "library" => {
            let typed = typed(payload, state);
            let id = ui::text(&kit::top(state), "id").to_owned();
            kit::change_top(state, &form_screen(&id, &typed));
            kit::push(state, json!({"screen": "library", "q": ""}));
        }
        "use-prompt" => {
            let at = data.as_u64().and_then(|at| usize::try_from(at).ok()).unwrap_or(usize::MAX);
            let prompt = prompts().await?.get(at).ok_or("This prompt is no longer there")?.1.clone();
            kit::pop(state);
            let id = ui::text(&kit::top(state), "id").to_owned();
            let model = Model { prompt, ..draft(state) };
            kit::change_top(state, &form_screen(&id, &model));
        }
        "pin" => {
            let model = find(&all(ctx).await?, id);
            save(ctx, id, Model { pinned: !model.pinned, ..model }).await?;
        }
        "remove-model" => {
            let name = kit::line(&find(&all(ctx).await?, id).name);
            if !kit::confirm(ctx, &format!("Remove the model \"{name}\"?"), "Its name and instructions are deleted. Models of xAI itself stay available.", "Remove").await? {
                return Ok(None);
            }
            let id = id.to_owned();
            kit::change_list(ctx, OWN, LIST, move |rows| rows.retain(|row| row["id"] != id.as_str())).await?;
            return Ok(Some("Model removed".into()));
        }
        "refresh-models" => {
            let count = refresh(ctx, &kit::key(payload, "apiKey", "xAI API key")?).await?;
            return Ok(Some(format!("{} loaded", kit::count(count, "model"))));
        }
        "export" => return Ok(Some(format!("Saved as {} in Downloads", export(ctx).await?))),
        "import" => kit::push(state, json!({"screen": "import"})),
        "import-file" => {
            if let Some(count) = import(ctx, payload).await? {
                kit::pop(state);
                return Ok(Some(format!("{} imported", kit::count(count, "model"))));
            }
        }
        _ => {}
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_models_come_before_those_of_the_service() {
        let own = |id: &str, pinned: bool, updated: &str| Model { pinned, updated_at: updated.into(), ..made(id, id, "x") };
        let all = joined(vec![own("old", false, "1"), own("new", false, "2"), own("pin", true, "0"), own("grok-4.3", false, "3")], &["grok-4.3".into(), "grok-4.20-fast".into()]);
        let ids: Vec<&str> = all.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["default", "pin", "grok-4.3", "new", "old", "grok-4.20-fast"]);
        assert_eq!((all[5].name.as_str(), find(&all, "gone").id.as_str(), title("я--b").as_str()), ("Grok 4.20 Fast", DEFAULT, "Я B"));
    }

    #[test]
    fn wrong_values_are_explained() {
        let send = |name: &str, degree: &str, option: &str| submitted(Model { name: name.into(), temperature: degree.into(), option: option.into(), ..Model::default() });
        assert_eq!(send("Имя", " 0,5", "grok-4.3").unwrap().temperature, "0.5");
        assert!(send("", "1", "x").unwrap_err().contains("name") && send("a", "1", "a b").unwrap_err().contains("without spaces"));
        for bad in ["", "2.1", "-1", "NaN", "x"] {
            assert!(send("a", bad, "x").unwrap_err().contains("0 to 2"), "{bad}");
        }
    }

    #[test]
    fn exported_files_of_both_kinds_are_read() {
        let file = r#"{"a": {"id": "a", "name": "Имя", "option": "grok-2", "prompt": "П", "temperature": 0.5, "pinned": true}, "b": {"id": "b"}, "c": 5, "d": {"name": "no id"}}"#;
        let found = imported(file).unwrap();
        assert_eq!((found.len(), found[0].temperature.as_str(), found[0].pinned, found[1].option.as_str(), found[1].temperature.as_str()), (2, "0.5", true, "b", "1"));
        assert_eq!(imported(r#"[{"id": "a"}, {"id": "a"}]"#).unwrap().len(), 1);
        for bad in ["", "[]", "{}", "5", "{\"a\": 1}", "text"] {
            assert!(imported(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_library_table_is_read() {
        let rows = table("act,prompt\r\n\"A, B\",\"Say \"\"hi\"\"\nand Привет\"\n,x\nC,Do it");
        assert_eq!(rows[1], ["A, B", "Say \"hi\"\nand Привет"]);
        assert_eq!((rows.len(), table("").len(), table("\"open").len()), (4, 0, 1));
    }
}
