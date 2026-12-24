//! The prompts that tidy a dictation, and the service that does it: the AI of Tezbar, or a server
//! with the protocol of OpenAI, such as Ollama.
use crate::{
    compat::{self, Service},
    kit::{self, Panel},
    task::Fault,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const STORE: &str = "prompts";
const MAX_PROMPTS: usize = 100;
const MAX_PROMPT: usize = 20_000;

/// Id, name and prompt.
const FIRST: [(&str, &str, &str); 6] = [
    ("default", "Email Format", "Turn this dictation into a polite email. Keep every fact and most of the wording, correct the grammar, and add a greeting and a closing if they are missing. Do not write a subject line."),
    ("bullet", "Bullet Points", "Turn this dictation into short bullet points that keep all important information. Answer with the bullet points only."),
    ("formal", "Formal Writing", "Rewrite this dictation in formal language for a professional document. Correct the grammar and keep all information."),
    ("command", "Generate Shell Command", "This dictation describes a task. Answer with one shell command that does it, and nothing else."),
    ("fix", "Fix transcription errors", "Correct spelling, grammar and words that were misheard in this dictation. Change nothing else, add nothing, and do not answer questions in it. Answer with the corrected text only."),
    ("table", "Make Markdown Table", "Arrange the information in this dictation as a Markdown table. Answer with the table only, without a code block."),
];

/// All prompts, and the id of the active one. It is empty when there are no prompts.
pub async fn all(ctx: &ExtensionContext) -> Result<(Vec<Value>, String), String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "Your prompts could not be read")?;
    let items = match store["items"].as_array() {
        Some(items) => items.clone(),
        None => first(),
    };
    let id = |item: &Value| ui::text(item, "id").to_owned();
    let active = items.iter().find(|p| p["id"] == store["active"]).or(items.first()).map(id).unwrap_or_default();
    Ok((items, active))
}

fn first() -> Vec<Value> {
    FIRST.iter().map(|(id, name, prompt)| json!({"id": id, "name": name, "prompt": prompt, "shortcut": ""})).collect()
}

async fn change<F>(ctx: &ExtensionContext, edit: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static,
{
    let done = sdk::update_store(ctx, STORE, move |store| {
        if !store["items"].is_array() {
            store.as_object_mut().ok_or("The saved data is damaged")?.insert("items".into(), json!(first()));
        }
        edit(kit::entries(store, "items")?)
    });
    done.await.map(|_| ())
}

async fn activate(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    let done = sdk::update_store(ctx, STORE, move |store| {
        store.as_object_mut().ok_or("The saved data is damaged")?.insert("active".into(), json!(id));
        Ok(())
    });
    done.await.map(|_| ())
}

// ---- Refining

pub enum Refine {
    Tezbar { prompt: String },
    Server { prompt: String, base: String, key: String, model: String },
}

/// How to refine with the chosen prompt, or with the active one. `None` without any prompt.
pub async fn refine(ctx: &ExtensionContext, payload: &Value, id: &str) -> Result<Option<Refine>, String> {
    let (items, active) = all(ctx).await?;
    let found = items.iter().find(|p| p["id"] == id).or_else(|| items.iter().find(|p| p["id"] == active.as_str()));
    let Some(prompt) = found.map(|p| ui::text(p, "prompt").to_owned()) else { return Ok(None) };
    if kit::preference(payload, "aiRefinementMethod") != "ollama" {
        return Ok(Some(Refine::Tezbar { prompt }));
    }
    let key = kit::preference(payload, "ollamaApiKey");
    let model = kit::preference(payload, "ollamaModel");
    let model = if model.is_empty() { "llama3.2:latest".into() } else { model };
    Ok(Some(Refine::Server { prompt, base: format!("{}/v1", server(payload)), key, model }))
}

/// The address of the server without `/v1`.
fn server(payload: &Value) -> String {
    let typed = kit::preference(payload, "ollamaEndpoint");
    let typed = if typed.is_empty() { "http://localhost:11434" } else { typed.as_str() };
    let bare = typed.trim_end_matches('/');
    bare.strip_suffix("/v1").unwrap_or(bare).trim_end_matches('/').to_owned()
}

impl Refine {
    pub async fn run(self, ctx: &ExtensionContext, text: &str) -> Result<String, Fault> {
        let answer = match self {
            Refine::Tezbar { prompt } => {
                let ask = json!({"prompt": format!("{prompt}\n\nDictation:\n{text}"), "options": {}});
                let reply = ctx.host("host.ai.ask", ask).await.map_err(|reason| format!("Tezbar AI did not answer ({}). Check the AI settings of Tezbar.", ui::clean_line(&reason, 200)))?;
                kit::said_by_host(&reply)
            }
            Refine::Server { prompt, base, key, model } => {
                let messages = json!([{"role": "system", "content": prompt}, {"role": "user", "content": text}]);
                let body = json!({"model": model, "messages": messages, "stream": false});
                let mut answer = String::new();
                let told = compat::ask(ctx, &Service { name: "The AI server", base: &base, key: &key }, &body, |piece| {
                    answer.push_str(piece);
                    Ok(())
                })
                .await?;
                if told.cut {
                    return Err("The answer of the model was cut off.".into());
                }
                answer
            }
        };
        let answer = without_thoughts(&answer);
        if answer.is_empty() { Err("The model returned an empty answer.".into()) } else { Ok(kit::clip(answer, kit::MAX_TEXT)) }
    }
}

/// Some local models write their thoughts in front of the answer.
fn without_thoughts(answer: &str) -> &str {
    let answer = answer.trim();
    match answer.strip_prefix("<think>").and_then(|rest| rest.split_once("</think>")) {
        Some((_, rest)) => rest.trim(),
        None => answer,
    }
}

/// Whether something answers at the address of the server.
async fn online(payload: &Value) -> bool {
    let (base, key) = (server(payload), kit::preference(payload, "ollamaApiKey"));
    let ask = |url: String| Request::get(url).allow_http().timeout(4);
    if ask(base.clone()).send().await.is_ok_and(|r| r.ok() || r.status == 405) {
        return true;
    }
    let mut models = ask(format!("{base}/v1/models"));
    if key.bytes().all(|b| b.is_ascii_graphic()) && !key.is_empty() {
        models = models.bearer(&key);
    }
    models.send().await.is_ok_and(|r| r.ok())
}

// ---- Screens

/// The choice of a prompt before a dictation.
pub async fn picker(ctx: &ExtensionContext, state: &mut Value, may_skip: bool) -> CoreResult {
    let (items, active) = all(ctx).await?;
    let mut view = View::default();
    // A shortcut works whichever row is selected.
    let quick: Vec<String> = items.iter().filter_map(|prompt| {
        let key = ui::text(prompt, "shortcut");
        let id = (!key.is_empty()).then(|| view.act(&format!("Use {}", ui::clean_line(ui::text(prompt, "name"), 100)), "pick", ui::text(prompt, "id")))?;
        if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id.as_str()).and_then(Value::as_object_mut) {
            action.insert("shortcut".into(), json!({"modifiers": ["cmd"], "key": key}));
        }
        Some(id)
    }).collect();
    let mut row = |prompt: &Value| {
        let id = ui::text(prompt, "id");
        let mut actions = vec![view.act("Dictate with This Prompt", "pick", id)];
        if may_skip {
            actions.push(view.act("Dictate without AI", "skip-ai", Value::Null));
        }
        actions.push(view.act("Configure Prompts", "go", "prompts"));
        actions.extend(quick.iter().filter(|q| **q != actions[0]).cloned().collect::<Vec<_>>());
        let mut row = ui::list_item(id, &ui::clean_line(ui::text(prompt, "name"), 200), "", None, actions);
        kit::accessories(&mut row, &[if id == active { "Active" } else { "" }, ui::text(prompt, "shortcut")]);
        kit::panel(&mut row, &kit::plain(&kit::clip(ui::text(prompt, "prompt"), 6000)), vec![]);
        row
    };
    // The active prompt is the first choice.
    let (mut rows, others): (Vec<&Value>, Vec<&Value>) = items.iter().partition(|p| p["id"] == active.as_str());
    rows.extend(others);
    let mut rows: Vec<Value> = rows.into_iter().map(&mut row).collect();
    let any = !rows.is_empty();
    if !any {
        let actions = [view.act("Configure Prompts", "go", "prompts")];
        rows.push(ui::empty("List.EmptyView", "There are no prompts", "Create one under Configure AI Refinement", &actions));
    }
    let props = json!({"navigationTitle": "Choose a Prompt", "searchBarPlaceholder": "Search prompts", "isShowingDetail": any});
    Ok(kit::show(view, state, "Choose a Prompt", ui::node("List", props, rows)))
}

pub async fn screen(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let id = data.as_str().unwrap_or_default();
    let mut done = "";
    match verb {
        "search" | "more" => return Ok(sdk::unchanged()),
        "start" | "check" => state["online"] = json!(kit::preference(payload, "aiRefinementMethod") == "ollama" && online(payload).await),
        "new" => return Ok(form(state, &Value::Null)),
        "edit" => {
            let items = all(ctx).await?.0;
            return Ok(form(state, items.iter().find(|p| p["id"] == id).ok_or("This prompt no longer exists")?));
        }
        "save" => {
            save(ctx, id, submitted(payload, state)?).await?;
            done = "Prompt saved";
        }
        "use" => {
            activate(ctx, id).await?;
            done = "This prompt is active now";
        }
        "remove" => {
            let items = all(ctx).await?.0;
            let name = items.iter().find(|p| p["id"] == id).map(|p| ui::clean_line(ui::text(p, "name"), 200)).ok_or("This prompt no longer exists")?;
            if !kit::confirm(ctx, &format!("Delete the prompt \"{name}\"?"), "This cannot be undone.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let id = id.to_owned();
            change(ctx, move |items| {
                items.retain(|p| p["id"] != id.as_str());
                Ok(())
            })
            .await?;
            done = "Prompt deleted";
        }
        _ => {}
    }
    state["writing"] = json!(false);
    let (items, active) = all(ctx).await?;
    let reply = list(&items, &active, payload, state);
    Ok(if done.is_empty() { reply } else { kit::with_notice(reply, done) })
}

fn list(items: &[Value], active: &str, payload: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let method = kit::preference(payload, "aiRefinementMethod");
    let (title, about, mark) = match method.as_str() {
        "raycast" => ("Tezbar AI", "Refines with the model chosen in the AI settings of Tezbar".to_owned(), "On"),
        "ollama" => {
            let mark = if state["online"] == true { "Online" } else { "Offline" };
            ("Ollama or another server", format!("{} at {}", ui::clean_line(&kit::preference(payload, "ollamaModel"), 100), ui::clean_line(&server(payload), 200)), mark)
        }
        _ => ("AI refinement is off", "Choose a method in the extension settings".to_owned(), "Off"),
    };
    let mut actions = vec![view.act("Open Settings", "settings", Value::Null)];
    if method == "ollama" {
        actions.push(view.act("Check Again", "check", Value::Null));
    }
    actions.push(view.act("Create Prompt", "new", Value::Null));
    let status = ui::list_item("status", title, &about, Some(mark), actions);
    let row = |prompt: &Value| {
        let id = ui::text(prompt, "id");
        let actions = vec![
            view.act("Use This Prompt", "use", id),
            view.act("Edit Prompt", "edit", id),
            view.act("Create Prompt", "new", Value::Null),
            view.act("Delete Prompt", "remove", id),
            view.act("Open Settings", "settings", Value::Null),
        ];
        let text = ui::clean_line(&kit::clip(ui::text(prompt, "prompt"), 200), 300);
        let mut row = ui::list_item(id, &ui::clean_line(ui::text(prompt, "name"), 200), &text, None, actions);
        kit::accessories(&mut row, &[if id == active { "Active" } else { "" }, ui::text(prompt, "shortcut")]);
        row
    };
    let rows = items.iter().map(row).collect();
    let props = json!({"navigationTitle": "Configure AI Refinement", "searchBarPlaceholder": "Search prompts"});
    let root = ui::node("List", props, vec![ui::section("Service", vec![status]), ui::section("Prompts", rows)]);
    kit::show(view, state, "Configure AI Refinement", root)
}

/// Every form has new field ids, because the app keeps what is typed by id.
fn form(state: &mut Value, prompt: &Value) -> Value {
    let number = kit::size(&state["form"], 0) + 1;
    state["form"] = json!(number);
    state["writing"] = json!(true);
    let title = if prompt.is_null() { "Create Prompt" } else { "Edit Prompt" };
    let mut view = View::default();
    let actions = vec![view.send("Save Prompt", "save", ui::text(prompt, "id"))];
    let back = view.hook("back", Value::Null);
    let id = |name: &str| format!("{name}-{number}");
    let fields = vec![
        kit::input("Form.TextField", &id("name"), "Name", ui::text(prompt, "name"), "For example Meeting Notes"),
        kit::input("Form.TextArea", &id("prompt"), "Prompt", ui::text(prompt, "prompt"), "What the model should do with your dictation"),
        kit::input("Form.TextField", &id("shortcut"), "Shortcut Key", ui::text(prompt, "shortcut"), "Optional: one letter or digit"),
    ];
    let root = ui::node("Form", json!({"navigationTitle": title, "actionIds": actions, "backActionId": back}), fields);
    kit::show(view, state, title, root)
}

fn submitted(payload: &Value, state: &Value) -> CoreResult {
    let value = |name: &str| kit::field(payload, &format!("{name}-{}", kit::size(&state["form"], 0))).trim().to_owned();
    let (name, prompt, shortcut) = (ui::clean_line(&value("name"), 200), value("prompt"), value("shortcut").to_lowercase());
    if name.is_empty() || prompt.is_empty() {
        return Err("A prompt needs a name and a text".into());
    }
    if prompt.len() > MAX_PROMPT {
        return Err("This prompt is too long".into());
    }
    if shortcut.chars().count() > 1 || !shortcut.chars().all(char::is_alphanumeric) {
        return Err("The shortcut key must be one letter or digit".into());
    }
    Ok(json!({"name": name, "prompt": prompt, "shortcut": shortcut}))
}

async fn save(ctx: &ExtensionContext, id: &str, mut prompt: Value) -> Result<(), String> {
    let id = if id.is_empty() { kit::new_id() } else { id.to_owned() };
    prompt["id"] = json!(id);
    change(ctx, move |items| {
        let key = ui::text(&prompt, "shortcut");
        if let Some(other) = items.iter().find(|p| !key.is_empty() && p["shortcut"] == key && p["id"] != id.as_str()) {
            return Err(format!("The prompt \"{}\" already has this shortcut key", ui::clean_line(ui::text(other, "name"), 100)));
        }
        match items.iter().position(|p| p["id"] == id.as_str()) {
            Some(at) => items[at] = prompt,
            None if items.len() >= MAX_PROMPTS => return Err(format!("Tezbar keeps at most {MAX_PROMPTS} prompts")),
            None => items.push(prompt),
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addresses_work_with_and_without_the_version() {
        for typed in ["http://pc:1/", "http://pc:1/v1", "http://pc:1/v1/"] {
            assert_eq!(server(&json!({"preferences": {"ollamaEndpoint": typed}})), "http://pc:1");
        }
        assert_eq!(server(&json!({})), "http://localhost:11434");
    }

    #[test]
    fn thoughts_are_left_out() {
        assert_eq!(without_thoughts("<think>hm\nhm</think>\n Да "), "Да");
        assert_eq!(without_thoughts(" <think> open"), "<think> open");
    }

    #[test]
    fn prompts_are_checked() {
        let send = |name: &str, prompt: &str, key: &str| submitted(&json!({"formValues": {"name-1": name, "prompt-1": prompt, "shortcut-1": key}}), &json!({"form": 1}));
        assert_eq!(send(" Имя ", " p ", "Я"), Ok(json!({"name": "Имя", "prompt": "p", "shortcut": "я"})));
        assert!(send("", "p", "").is_err() && send("n", " ", "").is_err());
        assert!(send("n", "p", "ab").unwrap_err().contains("one letter") && send("n", "p", "+").is_err());
    }
}
