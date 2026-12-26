//! Cloudflare Workers AI: ask a model, continue with follow-up questions, and manage the saved
//! conversations.
use crate::{
    kit::{self, Panel},
    talk::{self, Ask, Fault, Job, Question, Run},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const API: &str = "https://api.cloudflare.com/client/v4/accounts";
/// Models have small context windows, so only the latest exchanges go along.
const CONTEXT: usize = 25;
const MODEL_PAGE: usize = 100;
const REJECTED: &str = "Cloudflare rejected the account ID or API token. The token needs the Workers AI permission.";
/// Fast and cheap. Cloudflare names it as a replacement for the models below.
const DEFAULT_MODEL: &str = "@cf/zai-org/glm-4.7-flash";
/// Text models that Cloudflare ended on 1 October 2025 and 30 May 2026, and that the settings or a saved
/// conversation may still name. Source: https://developers.cloudflare.com/workers-ai/changelog/
const ENDED: [&str; 17] = [
    "@cf/deepseek-ai/deepseek-coder-6.7b-instruct-awq",
    "@cf/deepseek-ai/deepseek-math-7b-instruct",
    "@cf/google/gemma-3-12b-it",
    "@cf/meta/llama-2-7b-chat-fp16",
    "@cf/meta/llama-2-7b-chat-int8",
    "@cf/meta/llama-3-8b-instruct",
    "@cf/meta/llama-3-8b-instruct-awq",
    "@cf/meta/llama-3.1-70b-instruct",
    "@cf/meta/llama-3.1-8b-instruct",
    "@cf/meta/llama-3.1-8b-instruct-awq",
    "@cf/mistral/mistral-7b-instruct-v0.1",
    "@cf/qwen/qwen1.5-14b-chat-awq",
    "@cf/qwen/qwen1.5-7b-chat-awq",
    "@hf/google/gemma-7b-it",
    "@hf/mistral/mistral-7b-instruct-v0.2",
    "@hf/nexusflow/starling-lm-7b-beta",
    "@hf/nousresearch/hermes-2-pro-mistral-7b",
];

/// The model that answers in place of an ended one.
fn current(model: &str) -> &str {
    if ENDED.contains(&model) { DEFAULT_MODEL } else { model }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:dispose-session" => return talk::dispose(ctx, payload).await,
        "extension:run-command" => {
            let home = if command == "conversations" { "saved" } else { "ask" };
            *state = json!({"home": home, "screen": home});
            talk::typed(state, payload);
        }
        "extension:search-text-changed" if state["screen"] != "compose" => talk::typed(state, payload),
        "extension:refresh-session" if state["screen"] == "talk" => {}
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => Default::default(),
    };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Both are on dash.cloudflare.com: the account ID on the Workers AI page, and API tokens under My Profile. The token needs the Workers AI permission.";
    // Saved conversations can be read without an account.
    if state["home"] == "ask" {
        let wanted = [("accountId", "account ID"), ("apiToken", "API token")];
        if let Some(screen) = kit::missing(payload, state, "Cloudflare", &wanted, hint) {
            return Ok(screen);
        }
    }
    act(ctx, &verb, data.as_str().unwrap_or_default(), payload, state).await
}

async fn act(ctx: &ExtensionContext, verb: &str, id: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let chat = ui::text(state, "chat").to_owned();
    match verb {
        "refresh" if state["screen"] == "ask" => return start(ctx, payload, state).await,
        "refresh" => {
            talk::open(ctx).await?;
        }
        "model" => state["model"] = json!(kit::field(payload, "value")),
        "ask" => {
            let text = ui::text(state, "search").trim().to_owned();
            let model = ui::text(state, "model").to_owned();
            if model.is_empty() {
                return Err("Choose a model first".into());
            }
            let ask = Ask { chat: "", text: &text, again: None, model: &model, context: 0 };
            let id = talk::post(ctx, payload, ask, service).await?;
            show_chat(state, &id);
        }
        "open" => show_chat(state, id),
        "follow" | "again" | "compose-send" => {
            let store = talk::load(ctx).await?;
            let Some(conversation) = talk::find(&store, &chat) else {
                return Err("This conversation no longer exists".into());
            };
            let last = talk::turns(conversation).last();
            let (text, again) = match verb {
                "follow" => (talk::draft(state), None),
                "again" => (last.map(|t| ui::text(t, "asked").to_owned()), last.and_then(|t| t["id"].as_str())),
                _ => (Some(talk::composed(payload, state)), None),
            };
            if let Some(text) = text {
                let ask = Ask { chat: &chat, text: &text, again, model: ui::text(conversation, "model"), context: CONTEXT };
                talk::post(ctx, payload, ask, service).await?;
                if verb == "follow" {
                    talk::use_draft(state);
                }
            }
            state["screen"] = json!("talk");
        }
        "compose" => return Ok(talk::compose(state, "Ask Follow-Up", "")),
        "compose-back" => state["screen"] = json!("talk"),
        "stop" => {
            if let Some(run) = talk::run(payload) {
                run.stop().await;
            }
        }
        "back" => state["screen"] = state["home"].clone(),
        "copy-answer" | "copy-both" => {
            let store = talk::load(ctx).await?;
            let found = talk::find(&store, &chat).and_then(|c| talk::turns(c).iter().find(|t| t["id"] == id));
            let turn = found.ok_or("This answer no longer exists")?;
            let answer = ui::text(turn, "answer");
            return if verb == "copy-answer" {
                ui::copy_text(ctx, answer, "Answer copied").await
            } else {
                ui::copy_text(ctx, &format!("Q: {}\n\nA: {answer}", ui::text(turn, "asked")), "Question and answer copied").await
            };
        }
        "copy-last" => {
            let store = talk::load(ctx).await?;
            return ui::copy_text(ctx, talk::find(&store, id).map(talk::last_answer).unwrap_or_default(), "Answer copied").await;
        }
        "pin" | "unpin" => {
            let (id, pinned) = (id.to_owned(), verb == "pin");
            talk::change(ctx, move |store| {
                if let Some(chat) = talk::find_mut(store, &id) {
                    chat["pinned"] = json!(pinned);
                }
            })
            .await?;
            let said = if pinned { "Conversation pinned" } else { "Conversation unpinned" };
            return Ok(kit::with_notice(draw(ctx, payload, state).await?, said, true));
        }
        "delete" => {
            let store = talk::load(ctx).await?;
            let name = talk::find(&store, id).map(|c| ui::text(c, "title").to_owned()).unwrap_or_default();
            if !kit::confirm(ctx, &format!("Delete \"{name}\"?"), "The conversation is deleted from this computer.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            talk::remove(ctx, payload, id).await?;
            state["screen"] = state["home"].clone();
            return Ok(kit::with_notice(draw(ctx, payload, state).await?, "Conversation deleted", true));
        }
        "clear" => {
            let body = "All saved Cloudflare AI conversations are deleted from this computer, pinned ones too.";
            if !kit::confirm(ctx, "Delete all conversations?", body, "Delete All").await? {
                return Ok(sdk::unchanged());
            }
            if let Some(run) = talk::run(payload) {
                run.stop().await;
                talk::forget(payload);
            }
            talk::change(ctx, |store| store["chats"] = json!([])).await?;
            return Ok(kit::with_notice(draw(ctx, payload, state).await?, "All conversations deleted", true));
        }
        _ => {}
    }
    draw(ctx, payload, state).await
}

fn show_chat(state: &mut Value, id: &str) {
    state["screen"] = json!("talk");
    state["chat"] = json!(id);
    // What is in the search bar was the question, or a search in the list.
    talk::use_draft(state);
}

async fn draw(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    match ui::text(state, "screen") {
        "talk" => {
            let store = talk::load(ctx).await?;
            match talk::find(&store, ui::text(state, "chat")) {
                Some(chat) => Ok(talk_view(state, chat, talk::run(payload))),
                // Deleted, for example in another window.
                None if state["home"] == "ask" => Ok(ask_view(state)),
                None => Ok(saved_view(state, &store)),
            }
        }
        "saved" => Ok(saved_view(state, &talk::load(ctx).await?)),
        "compose" => Ok(sdk::unchanged()),
        _ => Ok(ask_view(state)),
    }
}

/// `@cf/meta/llama-3.1-8b-instruct` → `Llama 3.1 8b Instruct`.
fn model_name(id: &str) -> String {
    let words = id.rsplit('/').next().unwrap_or_default().split('-').filter(|w| !w.is_empty());
    let named = words.map(|w| {
        let mut letters = w.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    });
    ui::clean_line(&named.collect::<Vec<_>>().join(" "), 100)
}

// ---- Asking

/// Loads the models. The list of the last time helps when Cloudflare cannot be reached.
async fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let mut notice = None;
    match models(payload).await {
        Ok(found) => {
            state["models"] = json!(found);
            let _ = sdk::update_store(ctx, "models", move |store| {
                store["models"] = json!(found);
                Ok(())
            })
            .await;
        }
        Err(fault) => {
            let saved = sdk::read_store(ctx, "models").await.unwrap_or_default();
            if fault.key || kit::list(&saved["models"]).is_empty() {
                return Ok(kit::trouble(state, "Query Cloudflare AI", "Could not load the models", &fault.text, false));
            }
            state["models"] = kit::list(&saved["models"]).iter().filter(|m| m.as_str().is_some_and(|m| !ENDED.contains(&m))).cloned().collect();
            notice = Some(format!("Showing the models of the last time. {}", fault.text));
        }
    }
    let has = |model: &str| kit::list(&state["models"]).iter().any(|m| m == model);
    let wanted = [ui::text(state, "model").to_owned(), kit::preference(payload, "defaultModel"), DEFAULT_MODEL.to_owned()];
    let chosen = wanted.into_iter().find(|m| has(m)).or_else(|| state["models"][0].as_str().map(str::to_owned));
    state["model"] = json!(chosen.unwrap_or_default());
    let reply = ask_view(state);
    Ok(match notice {
        Some(text) => kit::with_notice(reply, &text, false),
        None => reply,
    })
}

async fn models(payload: &Value) -> Result<Vec<String>, Fault> {
    let account = kit::preference(payload, "accountId");
    let account = kit::segment(&account).map_err(|_| Fault::key("The account ID in the settings contains characters it cannot have."))?;
    let token = kit::preference(payload, "apiToken");
    let mut found = vec![];
    for page in 1..=10 {
        let url = format!("{API}/{account}/ai/models/search?per_page={MODEL_PAGE}&page={page}");
        let reply = Request::get(url).bearer(&token).timeout(20).send().await?;
        let result = result(reply.status, &reply.json().unwrap_or_default(), &token)?;
        let list = result.as_array().ok_or("Cloudflare sent an answer Tezbar could not read.")?;
        let new: Vec<String> = usable(list).into_iter().filter(|m| !found.contains(m)).collect();
        let more = list.len() >= MODEL_PAGE && !new.is_empty();
        found.extend(new);
        if !more {
            break;
        }
    }
    Ok(found)
}

fn usable(models: &[Value]) -> Vec<String> {
    models
        .iter()
        .filter(|m| m["task"]["name"] == "Text Generation" || ["llama", "mistral"].iter().any(|k| ui::text(m, "name").contains(k)))
        .map(|m| ui::text(m, "name").to_owned())
        .filter(|name| safe_model(name) && !ENDED.contains(&name.as_str()))
        .collect()
}

/// A model name is a part of the address: `@cf/maker/model`.
fn safe_model(name: &str) -> bool {
    name.len() <= 200 && name.split('/').map(|part| part.strip_prefix('@').unwrap_or(part)).all(|part| kit::segment(part) == Ok(part))
}

fn ask_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let model = ui::text(state, "model").to_owned();
    let refresh = view.act("Refresh Models", "refresh", Value::Null);
    let list = state["models"].clone();
    let options: Vec<(String, String)> = kit::list(&list).iter().filter_map(Value::as_str).map(|m| (m.to_owned(), model_name(m))).collect();
    let text = ui::clean_line(ui::text(state, "search"), 2000);
    let row = if options.is_empty() {
        ui::empty("List.EmptyView", "No models found", "Cloudflare offers no text model to this account.", std::slice::from_ref(&refresh))
    } else if text.is_empty() {
        ui::empty("List.EmptyView", "Ask Cloudflare AI", "Type a question above and press Enter.", std::slice::from_ref(&refresh))
    } else {
        let ask = view.act("Ask", "ask", Value::Null);
        ui::list_item("ask", &format!("Ask: {text}"), &model_name(&model), None, vec![ask, refresh.clone()])
    };
    let picker = kit::dropdown(&mut view, "Model", &model, "model", &[("Models", options)]);
    let props = json!({
        "searchBarPlaceholder": "Ask Cloudflare AI",
        "searchBarAccessory": picker,
        "__hasServerSearch": true,
        "filtering": false,
        "actionIds": [refresh],
    });
    kit::show(view, state, "Query Cloudflare AI", ui::node("List", props, vec![row]))
}

// ---- One conversation

/// The newest exchange is on top, so that Enter asks the follow-up question.
fn talk_view(state: &mut Value, chat: &Value, run: Option<Arc<Run>>) -> Value {
    let mut view = View::default();
    let (id, turns) = (ui::text(chat, "id"), talk::turns(chat));
    let writing = talk::draft(state).is_some();
    let mut busy = false;
    let mut rows = vec![];
    for (index, turn) in turns.iter().enumerate().rev() {
        let newest = index + 1 == turns.len();
        let shown = talk::shown(turn, run.as_ref(), if newest { 200_000 } else { 8000 });
        busy |= shown.busy;
        let key = ui::text(turn, "id");
        let mut actions = vec![];
        if writing {
            actions.push(view.act("Ask Follow-Up", "follow", Value::Null));
        }
        if shown.busy {
            actions.push(view.act("Stop", "stop", Value::Null));
        }
        let again = newest && !shown.busy;
        if again && shown.incomplete {
            actions.push(view.act("Ask Again", "again", Value::Null));
        }
        if !shown.text.trim().is_empty() {
            actions.push(view.act("Copy Answer", "copy-answer", key));
            actions.push(view.act("Copy Question and Answer", "copy-both", key));
        }
        if again && !shown.incomplete {
            actions.push(view.act("Ask Again", "again", Value::Null));
        }
        actions.push(view.act("Write a Longer Question", "compose", Value::Null));
        actions.push(pin_action(&mut view, chat));
        actions.push(view.act("Delete Conversation", "delete", id));
        actions.push(view.act("Open Settings", "settings", Value::Null));
        let title = format!("Q{}: {}", index + 1, ui::clean_line(ui::text(turn, "asked"), 200));
        let status = if shown.busy { "Answering" } else if shown.incomplete { "Incomplete" } else { "" };
        let mut row = ui::list_item(key, &title, "", Some(status), actions);
        kit::panel(&mut row, &shown.markdown, vec![]);
        rows.push(row);
    }
    let name = model_name(current(ui::text(chat, "model")));
    let props = json!({
        "navigationTitle": name,
        "searchBarPlaceholder": "Ask a follow-up question",
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": true,
        "isLoading": busy,
        "backActionId": view.hook("back", Value::Null),
    });
    let section = ui::section(&format!("{name} · {}", kit::plural(turns.len(), "exchange")), rows);
    kit::show(view, state, &name, ui::node("List", props, vec![section]))
}

fn pin_action(view: &mut View, chat: &Value) -> String {
    let id = ui::text(chat, "id");
    if chat["pinned"] == true { view.act("Unpin Conversation", "unpin", id) } else { view.act("Pin Conversation", "pin", id) }
}

// ---- All conversations

fn saved_view(state: &mut Value, store: &Value) -> Value {
    let mut view = View::default();
    // The search bar also takes follow-up questions, so its text is compared here, not by the app.
    let needle = ui::text(state, "search").trim().to_lowercase();
    let matches = |chat: &&Value| {
        let text = |t: &Value| format!("{} {}", ui::text(t, "asked"), ui::text(t, "answer")).to_lowercase();
        needle.is_empty() || model_name(ui::text(chat, "model")).to_lowercase().contains(&needle) || talk::turns(chat).iter().any(|t| text(t).contains(&needle))
    };
    let mut groups = [vec![], vec![]];
    for chat in talk::chats(store).iter().filter(matches) {
        let id = ui::text(chat, "id");
        let actions = vec![
            view.act("Continue Conversation", "open", id),
            pin_action(&mut view, chat),
            view.act("Copy Last Answer", "copy-last", id),
            view.act("Delete Conversation", "delete", id),
            view.act("Delete All Conversations", "clear", Value::Null),
        ];
        let last = kit::clip(&ui::clean_line(talk::last_answer(chat), 600), 160);
        let mut row = ui::list_item(id, ui::text(chat, "title"), &last, None, actions);
        let time = kit::local_time(&chat["updated"]).unwrap_or_default();
        kit::accessories(&mut row, &[&model_name(ui::text(chat, "model")), &kit::plural(talk::turns(chat).len(), "exchange"), &time]);
        groups[usize::from(chat["pinned"] != true)].push(row);
    }
    let [pinned, recent] = groups;
    let mut children: Vec<Value> =
        [("Pinned", pinned), ("Recent", recent)].into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    if children.is_empty() {
        let (title, body) = match needle.is_empty() {
            true => ("No conversations yet", "Start one with \"Query Cloudflare AI\"."),
            false => ("No conversations found", "Try other words."),
        };
        children.push(ui::empty("List.EmptyView", title, body, &[]));
    }
    let props = json!({"searchBarPlaceholder": "Search conversations", "__hasServerSearch": true, "filtering": false});
    kit::show(view, state, "View Conversations", ui::node("List", props, children))
}

// ---- The service

fn service(_: ExtensionContext, run: Arc<Run>, mut question: Question) -> Job {
    Box::pin(async move {
        question.model = current(&question.model).to_owned();
        let settings = json!({"preferences": question.preferences});
        let wanted = [("accountId", "account ID"), ("apiToken", "API token")];
        if kit::missing(&settings, &mut json!({}), "Cloudflare", &wanted, "").is_some() {
            return Err(Fault::key("Add your Cloudflare account ID and API token in the extension settings."));
        }
        let (account, token) = (kit::preference(&settings, "accountId"), kit::preference(&settings, "apiToken"));
        let account = kit::segment(&account)?;
        if !safe_model(&question.model) {
            return Err("This model name is not valid. Choose another model.".into());
        }
        let url = format!("{API}/{account}/ai/run/{}", question.model);
        let reply = Request::post(url, body(&question)).bearer(&token).timeout(150).send().await?;
        let result = result(reply.status, &reply.json().unwrap_or_default(), &token)?;
        run.append(answer(&result).trim())
    })
}

/// What a model family expects: a list of messages under one of two names, or one text.
fn body(question: &Question) -> Value {
    let message = |role: &str, text: &str| json!({"role": role, "content": text});
    let mut messages: Vec<Value> = question.before.iter().flat_map(|(asked, answered)| [message("user", asked), message("assistant", answered)]).collect();
    messages.push(message("user", &question.text));
    let model = question.model.as_str();
    if model.contains("gpt-oss") {
        return json!({"input": messages});
    }
    if ["llama", "mistral", "granite", "qwen", "gemma", "phi", "glm", "deepseek"].iter().any(|family| model.contains(family)) {
        return json!({"messages": messages});
    }
    if question.before.is_empty() {
        return json!({"prompt": question.text});
    }
    let mut prompt: String = question.before.iter().map(|(asked, answered)| format!("Q: {asked}\n\nA: {answered}\n\n")).collect();
    prompt += &format!("Q: {}", question.text);
    json!({"prompt": prompt})
}

/// The `result` of a reply, or why there is none.
fn result(status: u16, reply: &Value, token: &str) -> CoreResultOrFault {
    let ok = (200..300).contains(&status);
    if ok && reply["success"] == true {
        return Ok(reply["result"].clone());
    }
    let code = reply["errors"][0]["code"].as_i64().unwrap_or(0);
    let said = kit::said(reply, &[token]);
    Err(match status {
        401 | 403 => Fault::key(REJECTED),
        _ if matches!(code, 6003 | 9106 | 9109 | 10000 | 10001) => Fault::key(REJECTED),
        _ if code == 5007 || said.contains("No such model") => {
            "Cloudflare no longer has this model. Choose another one in a new question, or change \"Default Model\" in the extension settings.".into()
        }
        404 if said.is_empty() => "Cloudflare could not find this account or model.".into(),
        429 => "Cloudflare is limiting your requests, or the free allowance of today is used up. Try again later.".into(),
        500..=599 => format!("Cloudflare is having problems (HTTP {status}). Try again later.").into(),
        _ if ok && said.is_empty() => "Cloudflare sent an answer Tezbar could not read.".into(),
        _ if said.is_empty() => format!("Cloudflare refused the request (HTTP {status}).").into(),
        _ => format!("Cloudflare refused the request: {said}").into(),
    })
}

type CoreResultOrFault = Result<Value, Fault>;

/// The text of an answer, in any of the forms the models use.
fn answer(result: &Value) -> String {
    let filled = |v: &Value| v.as_str().filter(|t| !t.trim().is_empty()).map(str::to_owned);
    let from_output = || {
        let message = kit::list(&result["output"]).iter().find(|o| o["type"] == "message" && o["role"] == "assistant")?;
        let parts: String = kit::list(&message["content"]).iter().filter(|c| c["type"] == "output_text").map(|c| ui::text(c, "text")).collect();
        (!parts.trim().is_empty()).then_some(parts)
    };
    filled(result)
        .or_else(|| filled(&result["response"]))
        .or_else(from_output)
        .or_else(|| filled(&result["choices"][0]["message"]["content"]))
        .or_else(|| filled(&result["choices"][0]["text"]))
        .or_else(|| filled(&result[0]["content"]))
        .or_else(|| filled(&result[0]["generated_text"]))
        .unwrap_or_else(|| {
            // A structured answer is shown as it is. An empty text is no answer.
            let value = if result["response"].is_object() || result["response"].is_array() { &result["response"] } else { result };
            let known = ["response", "output", "choices"].iter().any(|k| !result[k].is_null()) && value == result;
            if known || value.is_null() || value.is_string() {
                return String::new();
            }
            kit::fenced("json", &serde_json::to_string_pretty(value).unwrap_or_default())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_in_every_known_form() {
        for form in [
            json!("да 👋"),
            json!({"response": "да 👋"}),
            json!({"output": [{"type": "reasoning"}, {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "да 👋"}]}]}),
            json!({"choices": [{"message": {"content": "да 👋"}}]}),
            json!([{"content": "да 👋"}]),
            json!([{"generated_text": "да 👋"}]),
        ] {
            assert_eq!(answer(&form), "да 👋", "{form}");
        }
        assert!(answer(&json!({"response": {"a": 1}})).contains("\"a\": 1"));
        assert!(answer(&json!({"other": 1})).starts_with("```json"));
        for empty in [json!(null), json!(""), json!({"response": ""}), json!({"response": null, "choices": [{"message": {"content": null}}]})] {
            assert_eq!(answer(&empty), "", "{empty}");
        }
    }

    #[test]
    fn each_model_family_gets_its_own_request() {
        let ask = |model: &str, before: &[(&str, &str)]| {
            let before = before.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
            body(&Question { model: model.into(), before, text: "c".into(), ..Question::default() })
        };
        assert_eq!(ask("@cf/openai/gpt-oss-120b", &[])["input"][0]["content"], "c");
        for model in ["@cf/meta/llama-3-8b", DEFAULT_MODEL, "@cf/deepseek-ai/deepseek-v4.1-flash-1214"] {
            assert_eq!(kit::list(&ask(model, &[("a", "b")])["messages"]).len(), 3, "{model}");
        }
        assert_eq!(ask("@cf/other/x", &[]), json!({"prompt": "c"}));
        assert_eq!(ask("@cf/other/x", &[("a", "b")]), json!({"prompt": "Q: a\n\nA: b\n\nQ: c"}));
    }

    #[test]
    fn refusals_are_specific_and_never_contain_the_token() {
        let error = |code: i64, text: &str| json!({"success": false, "errors": [{"code": code, "message": text}]});
        assert!(result(400, &error(9106, "Authentication failed"), "t").unwrap_err().key);
        assert!(result(403, &Value::Null, "t").unwrap_err().key);
        assert!(result(429, &error(4006, "neurons"), "t").unwrap_err().text.contains("allowance"));
        let said = result(400, &error(5006, "Bad input SECRET"), "SECRET").unwrap_err();
        assert!(said.text.ends_with("Bad input [hidden]") && !said.key, "{said:?}");
        assert!(result(400, &error(5007, "No such model"), "t").unwrap_err().text.contains("\"Default Model\""));
        assert!(result(200, &Value::Null, "t").unwrap_err().text.contains("could not read"));
        assert_eq!(result(200, &json!({"success": true, "result": 1}), "t"), Ok(json!(1)));
    }

    #[test]
    fn model_names_are_readable_and_safe() {
        assert_eq!(model_name("@cf/meta/llama-3.1-8b-instruct"), "Llama 3.1 8b Instruct");
        assert_eq!(model_name(""), "");
        assert!(safe_model("@cf/meta/llama-3.1-8b-instruct") && safe_model("@hf/a/b_c"));
        for bad in ["", "@cf/../../x", "a?b", "a//b", "@cf/ a/b"] {
            assert!(!safe_model(bad), "{bad}");
        }
        let list = [json!({"name": "@cf/a/b", "task": {"name": "Text Generation"}}), json!({"name": "@cf/x/llama-guard"}), json!({"name": "@cf/a/image", "task": {"name": "Text-to-Image"}}), json!({"task": 1})];
        assert_eq!(usable(&list), ["@cf/a/b", "@cf/x/llama-guard"]);
    }

    #[test]
    fn an_ended_model_is_replaced_and_not_offered() {
        let old = "@cf/meta/llama-3.1-8b-instruct";
        assert_eq!((current(old), current("@cf/a/b"), current(DEFAULT_MODEL)), (DEFAULT_MODEL, "@cf/a/b", DEFAULT_MODEL));
        assert!(usable(&[json!({"name": old, "task": {"name": "Text Generation"}})]).is_empty());
        assert!(!include_str!("../cloudflare-ai/extension.json").contains(old));
    }
}
