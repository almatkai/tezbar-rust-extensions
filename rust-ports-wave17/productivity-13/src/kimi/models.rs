//! The user's models: a Kimi model with a name, instructions and a limit of its own. After the
//! accepted lane `productivity-05`.
use super::api;
use crate::{
    chat,
    kit::{self, Panel, View, ASIDE},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicI64, Ordering},
    Arc, Mutex, OnceLock,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

pub const OWN: &str = "models";
const SERVICE: &str = "service-models";
pub const DEFAULT: &str = "default";
const FIRST_PROMPT: &str = "You are a useful assistant";
/// What Moonshot AI offers today, until the service has been asked.
const KNOWN: [&str; 3] = ["kimi-k3.1-pro", "kimi-k3.1-pro-highspeed", "kimi-k3"];
/// The limit that the service itself uses, and the highest one.
const TOKENS: &str = "131072";
const MOST_TOKENS: u64 = 1_048_576;
const HOUR: i64 = 3_600_000;
/// The table of prompts that the original extension offers.
const LIBRARY: &str = "https://gist.githubusercontent.com/florisdobber/35f702f0bab6816ac847b182be6f4903/raw/2f6a8296dc5818d76ed594b318e064f9983e0715/prompts.csv";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The model of the service.
    pub option: String,
    pub prompt: String,
    pub max_tokens: String,
    pub pinned: bool,
    pub created: i64,
    pub updated: i64,
}

fn made(id: &str, name: &str, option: &str) -> Model {
    Model { id: id.into(), name: name.into(), option: option.into(), prompt: FIRST_PROMPT.into(), max_tokens: TOKENS.into(), ..Model::default() }
}

/// "kimi-k3.1-pro" becomes "Kimi K3.1 Pro".
fn title(option: &str) -> String {
    let word = |word: &str| word.chars().next().map(|first| first.to_uppercase().chain(word.chars().skip(1)).collect::<String>());
    option.split('-').filter_map(word).collect::<Vec<_>>().join(" ")
}

async fn own(ctx: &ExtensionContext) -> Result<Vec<Model>, String> {
    Ok(kit::read_list(ctx, OWN).await?.into_iter().filter_map(saved).collect())
}

/// A model from the store. One that was saved with a model that has ended goes on with a current one.
fn saved(row: Value) -> Option<Model> {
    let mut model: Model = serde_json::from_value(row).ok()?;
    if api::retired(&model.option) {
        model.option = api::SUCCESSOR.into();
    }
    Some(model)
}

/// The names of the service's models, as they were last time.
async fn options(ctx: &ExtensionContext) -> Vec<String> {
    let kept = sdk::read_store(ctx, SERVICE).await.unwrap_or_default();
    let found: Vec<String> = kit::list(&kept["ids"]).iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    if found.is_empty() { KNOWN.map(str::to_owned).to_vec() } else { found }
}

/// The default model, then pinned ones, then the others, newest first.
fn joined(own: Vec<Model>, options: &[String]) -> Vec<Model> {
    let mut all = own;
    if !all.iter().any(|model| model.id == DEFAULT) {
        let first = options.iter().find(|option| *option == KNOWN[0]).or(options.first()).map_or(KNOWN[0], String::as_str);
        all.push(made(DEFAULT, "Default Model", first));
    }
    all.sort_by_key(|model| (model.id != DEFAULT, !model.pinned, std::cmp::Reverse(model.updated)));
    all
}

pub async fn all(ctx: &ExtensionContext) -> Result<Vec<Model>, String> {
    Ok(joined(own(ctx).await?, &options(ctx).await))
}

/// The model with this id, or the default one when it is gone.
pub fn find(models: &[Model], id: &str) -> Model {
    models.iter().find(|model| model.id == id).or(models.first()).cloned().unwrap_or_default()
}

// ---- The service's models ----

async fn refresh(ctx: &ExtensionContext, key: &str) -> Result<usize, String> {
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
    let Ok(key) = kit::key(payload, "apiKey", super::KEY) else { return };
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
    let all = all(ctx).await?;
    let (mut view, query) = (View::default(), kit::query(state));
    let new = view.act("Create Model", "new", query.trim());
    let new = view.keyed(new, &["cmd"], "n");
    let (mut pinned, mut others) = (vec![], vec![]);
    for model in all.iter().filter(|model| kit::matches(&query, &[&model.name, &model.prompt, &model.option])).take(kit::MAX_ROWS) {
        let id = model.id.as_str();
        let edit = view.act("Edit Model", "edit", id);
        let mut actions = vec![view.keyed(edit, &["cmd"], "e"), new.clone()];
        if id != DEFAULT {
            actions.push(view.act(if model.pinned { "Unpin Model" } else { "Pin Model" }, "pin-model", id));
            let remove = view.danger("Remove", "remove-model", id);
            actions.push(view.keyed(remove, &["cmd"], "d"));
        }
        actions.extend([view.act("Refresh Models", "refresh-models", Value::Null), view.act("Open Settings", "settings", Value::Null)]);
        let updated = if model.updated > 0 { kit::local_time(model.updated) } else { String::new() };
        let mut row = kit::row(id, &kit::line(&model.name), "", "✨", &[&kit::clip(&updated, 10)], &actions);
        let created = if model.created > 0 { kit::local_time(model.created) } else { String::new() };
        let facts = [("Model", kit::line(&model.option)), ("Max tokens", model.max_tokens.clone()), ("Updated at", updated), ("Created at", created)];
        kit::aside(&mut row, &kit::plain(&kit::clip(&model.prompt, 3000)), kit::labels(ASIDE, &facts));
        if model.pinned { pinned.push(row) } else { others.push(row) }
    }
    if pinned.is_empty() && others.is_empty() {
        return Ok(kit::notice(state, view, "No Matching Models", "Try another word, or create a model.", &[new]));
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
    let field = |name: &str| format!("{name}-{}", screen["n"]);
    let mut view = View::default();
    let actions = [view.send("Save Model", "save-model", Value::Null), view.send("Show Prompt Library", "library", Value::Null)];
    let mut options = options(ctx).await;
    if !model.option.is_empty() && !options.contains(&model.option) {
        options.push(model.option.clone());
    }
    let titles: Vec<(String, String)> = options.into_iter().map(|id| (format!("{} ({id})", title(&id)), id)).collect();
    let options: Vec<(&str, &str)> = titles.iter().map(|(title, id)| (id.as_str(), title.as_str())).collect();
    let mut fields = vec![
        kit::choice(&field("option"), "Model", &model.option, &options),
        kit::field("TextField", &field("name"), "Name", &model.name, "Name your model"),
        kit::field("TextArea", &field("prompt"), "Prompt", &model.prompt, "How Kimi should answer"),
        kit::field("TextField", &field("tokens"), "Max Token Output", &model.max_tokens, TOKENS),
        kit::remark("", "The limit covers what the model thinks and what it answers. With a low limit it may not come to an answer."),
    ];
    if screen["id"] != DEFAULT {
        fields.push(kit::checkbox(&field("pinned"), "Pinned", "Pin model", model.pinned));
    }
    let title = if screen["id"] == "" { "Create Model" } else { "Edit Model" };
    Ok(kit::finish(state, view, title, kit::form(&actions, fields)))
}

/// The values of the form as they are.
fn typed(payload: &Value, state: &Value) -> Model {
    let screen = kit::top(state);
    let field = |name: &str| format!("{name}-{}", screen["n"]);
    let pinned = &payload["formValues"][field("pinned")];
    Model {
        name: kit::entered_line(payload, &field("name")),
        prompt: kit::entered(payload, &field("prompt")),
        max_tokens: kit::entered_line(payload, &field("tokens")),
        option: kit::entered_line(payload, &field("option")),
        pinned: pinned == &json!(true) || pinned == "true",
        ..draft(state)
    }
}

fn submitted(model: Model) -> Result<Model, String> {
    if model.name.is_empty() {
        return Err("Give the model a name".into());
    }
    let limit = model.max_tokens.replace([' ', ',', '_'], "").parse::<u64>().ok().filter(|limit| (1..=MOST_TOKENS).contains(limit));
    let limit = limit.ok_or_else(|| format!("Max token output must be a whole number from 1 to {MOST_TOKENS}"))?;
    if !chat::is_model(&model.option) {
        return Err("Choose a model".into());
    }
    Ok(Model { max_tokens: limit.to_string(), ..model })
}

async fn save(ctx: &ExtensionContext, id: &str, model: Model) -> Result<(), String> {
    let id = if id.is_empty() { kit::new_id()? } else { id.to_owned() };
    let now = kit::now();
    let model = Model { id, created: if model.created > 0 { model.created } else { now }, updated: now, ..model };
    kit::change_list(ctx, OWN, move |rows| {
        rows.retain(|row| row["id"] != model.id.as_str());
        rows.push(json!(model));
        Ok(())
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
        let mut row = kit::row(&format!("prompt-{at}"), name, "", "📖", &[], &actions);
        kit::aside(&mut row, &kit::plain(&kit::clip(prompt, 2000)), vec![]);
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Matching Prompts", "Try another word.", &[]));
    }
    Ok(kit::finish(state, view, "Prompt Library", ui::node("List", json!({"searchBarPlaceholder": "Search prompts", "isShowingDetail": true}), rows)))
}

/// Does what an action of these screens asks for. The text is a notice for the user.
pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> Result<Option<String>, String> {
    let id = data.as_str().unwrap_or_default();
    match verb {
        "new" => {
            let option = find(&all(ctx).await?, DEFAULT).option;
            let name = if id.is_empty() { title(&option) } else { kit::line(id) };
            kit::push(state, form_screen("", &made("", &name, &option)));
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
        "pin-model" => {
            let model = find(&all(ctx).await?, id);
            save(ctx, &model.id, Model { pinned: !model.pinned, ..model.clone() }).await?;
        }
        "remove-model" => {
            let name = kit::line(&find(&all(ctx).await?, id).name);
            if !kit::confirm(ctx, &format!("Remove the model “{name}”?"), "Its name and instructions are deleted. This cannot be undone.", "Remove").await? {
                return Ok(None);
            }
            let id = id.to_owned();
            kit::change_list(ctx, OWN, move |rows| {
                rows.retain(|row| row["id"] != id.as_str());
                Ok(())
            })
            .await?;
            return Ok(Some("Model removed".into()));
        }
        "refresh-models" => {
            let count = refresh(ctx, &kit::key(payload, "apiKey", super::KEY)?).await?;
            return Ok(Some(format!("{} of Kimi loaded", kit::count(count, "model"))));
        }
        _ => {}
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_model_comes_first() {
        let own = |id: &str, pinned: bool, updated: i64| Model { pinned, updated, ..made(id, id, "x") };
        let all = joined(vec![own("old", false, 1), own("new", false, 2), own("pin", true, 0)], &["kimi-k9".into()]);
        let ids: Vec<&str> = all.iter().map(|model| model.id.as_str()).collect();
        assert_eq!((ids, all[0].option.as_str()), (vec!["default", "pin", "new", "old"], "kimi-k9"));
        assert_eq!(joined(vec![], &["a".into(), KNOWN[0].into()])[0].option, KNOWN[0]);
        assert_eq!((find(&all, "gone").id.as_str(), title("kimi-k3.1-pro").as_str()), (DEFAULT, "Kimi K3.1 Pro"));
    }

    #[test]
    fn a_saved_model_that_has_ended_goes_on_with_a_current_one() {
        let option = |option: &str| saved(json!(Model { prompt: "Кратко".into(), ..made("a", "Mine", option) })).map(|model| (model.option, model.prompt));
        for (kept, used) in [("kimi-k2.6", "kimi-k3"), ("moonshot-v1-8k", "kimi-k3"), ("kimi-k3.1-pro", "kimi-k3.1-pro"), ("own-model", "own-model")] {
            assert_eq!(option(kept), Some((used.into(), "Кратко".into())), "{kept}");
        }
        assert!(KNOWN.contains(&api::SUCCESSOR) && saved(json!(5)).is_none());
    }

    #[test]
    fn wrong_values_are_explained() {
        let send = |name: &str, limit: &str, option: &str| submitted(Model { name: name.into(), max_tokens: limit.into(), option: option.into(), ..Model::default() });
        assert_eq!(send("Имя", "16 000", "kimi-k3").unwrap().max_tokens, "16000");
        assert!(send("", "1", "x").unwrap_err().contains("name") && send("a", "1", "").unwrap_err().contains("Choose"));
        for bad in ["", "0", "-1", "1.5", "x", "1048577", "99999999999999999999999"] {
            assert!(send("a", bad, "x").unwrap_err().contains("whole number"), "{bad}");
        }
    }

    #[test]
    fn the_library_table_is_read() {
        let rows = table("name,prompt\r\n\"A, B\",\"Say \"\"hi\"\"\nand Привет\"\n,x\nC,Do it");
        assert_eq!(rows[1], ["A, B", "Say \"hi\"\nand Привет"]);
        assert_eq!((rows.len(), table("").len(), table("\"open").len()), (4, 0, 1));
    }
}
