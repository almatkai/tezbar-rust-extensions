//! One question to several models at once.
use super::{gateway, gateway::Access, Message};
use crate::{
    kit::{self, Panel, View},
    task::{self, Fault, Run, MAX_ANSWER},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::task::JoinSet;

const MOST_MODELS: usize = 20;

pub fn screen(text: &str, models: &[String]) -> Value {
    json!({"screen": "compare", "n": kit::now(), "text": text, "models": models})
}

fn names(value: &Value) -> Vec<String> {
    kit::list(value).iter().filter_map(|name| name.as_str().map(str::to_owned)).collect()
}

/// The question and the models in the form as they are.
pub fn typed(payload: &Value, state: &Value) -> (String, Vec<String>) {
    let n = kit::top(state)["n"].clone();
    (kit::entered(payload, &format!("question-{n}")), names(&payload["formValues"][format!("models-{n}")]))
}

pub fn form(state: &mut Value, access: &Access) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let chosen = names(&screen["models"]);
    let actions = [view.send("Compare", "compare", Value::Null), view.send("Add Another Gateway Model", "choose", Value::Null)];
    let mut options = access.models.clone();
    options.extend(chosen.iter().filter(|model| !access.models.contains(model)).cloned());
    let items = options.iter().map(|model| ui::node("Form.TagPicker.Item", json!({"value": model, "title": model}), vec![])).collect();
    let picker = json!({"id": format!("models-{}", screen["n"]), "title": "Select Models", "placeholder": "Select models to compare", "defaultValue": chosen});
    let mut question = kit::field("TextArea", &format!("question-{}", screen["n"]), "Question", ui::text(&screen, "text"), "Enter your question here");
    question["props"]["autoFocus"] = json!(true);
    let mut fields = vec![question, ui::node("Form.TagPicker", picker, items), kit::remark("", "Every selected model answers the same question. Each answer is billed on its own.")];
    if !access.token_pass_only {
        fields.push(kit::remark("", super::HINT));
    }
    kit::finish(state, view, "Compare Models", kit::form(&actions, fields))
}

/// Changes what is known about one model of the comparison.
fn note(run: &Run, at: usize, change: impl FnOnce(&mut serde_json::Map<String, Value>)) {
    run.change(|now| {
        if let Some(row) = now.extra["models"].get_mut(at).and_then(Value::as_object_mut) {
            change(row);
        }
    });
}

async fn one(ctx: ExtensionContext, run: Arc<Run>, access: Access, messages: Vec<Message>, at: usize) {
    let model = ui::text(&run.snapshot().extra["models"][at], "model").to_owned();
    let take = |piece: &str| {
        let mut size = 0;
        note(&run, at, |row| {
            if let Some(Value::String(text)) = row.get_mut("text") {
                text.push_str(piece);
                size = text.len();
            }
        });
        if size > MAX_ANSWER { Err(Fault::from("The answer is longer than Tezbar shows.")) } else { Ok(()) }
    };
    let result = gateway::ask(&ctx, &access, &model, &messages, take).await;
    note(&run, at, |row| {
        let (status, reason) = result.map_or_else(|fault| ("error", fault.text), |()| ("completed", String::new()));
        row.insert("status".into(), json!(status));
        row.insert("error".into(), json!(reason));
    });
    let _ = ctx.invalidate();
}

/// Asks all models at the same time. One that fails does not disturb the others.
pub fn start(ctx: &ExtensionContext, payload: &Value, access: &Access, question: &str, models: &[String]) -> Result<(), String> {
    if question.is_empty() {
        return Err("Enter a question".into());
    }
    if models.is_empty() {
        return Err("Select at least one model".into());
    }
    if models.len() > MOST_MODELS {
        return Err(format!("Select at most {MOST_MODELS} models"));
    }
    let rows: Vec<Value> = models.iter().map(|model| json!({"model": model, "status": "generating", "text": "", "error": ""})).collect();
    let (count, access) = (rows.len(), access.clone());
    let messages = vec![Message { role: "user".into(), content: question.to_owned() }];
    // An older comparison ends here.
    task::forget(payload);
    task::start(ctx, payload, json!({"question": question, "models": rows}), move |ctx, run| async move {
        let mut all = JoinSet::new();
        for at in 0..count {
            all.spawn(one(ctx.clone(), run.clone(), access.clone(), messages.clone(), at));
        }
        while all.join_next().await.is_some() {}
        Ok(())
    })?;
    Ok(())
}

/// The answers. `None` when there is no comparison.
pub fn results(payload: &Value, state: &mut Value) -> Option<Value> {
    let now = task::run(payload)?.snapshot();
    let models = kit::list(&now.extra["models"]);
    let (mut view, query) = (View::default(), kit::query(state));
    let room = kit::room(models.len());
    let found: Vec<(usize, &Value)> = models.iter().enumerate().filter(|(_, row)| kit::matches(&query, &[ui::text(row, "model")])).collect();
    let mut rows = vec![];
    for (at, row) in found {
        let model = ui::text(row, "model");
        let text = kit::foreign_markdown(&kit::clip(ui::text(row, "text").trim(), room));
        let mut actions = vec![view.act("New Comparison", "new-comparison", Value::Null)];
        if !text.is_empty() {
            let copy = view.act("Copy Response", "copy-response", at);
            actions.push(view.keyed(copy, &["cmd"], "c"));
        }
        let all = view.act("Copy All Responses", "copy-all", Value::Null);
        actions.push(view.keyed(all, &["cmd", "shift"], "c"));
        let (icon, status, body) = match ui::text(row, "status") {
            "completed" => ("✅", "Completed", text),
            "error" => ("⚠️", "Error", format!("{text}\n\n**No complete answer from this model.** {}", ui::escape_markdown(ui::text(row, "error")))),
            _ if text.is_empty() => ("⏳", "Generating", "*Waiting…*".into()),
            _ => ("⏳", "Generating", text),
        };
        let mut item = kit::row(&format!("model-{at}"), model, status, icon, &[], &actions);
        kit::aside(&mut item, &format!("# {}\n\n{body}", ui::escape_markdown(model)), vec![]);
        rows.push(item);
    }
    let title = format!("Model Comparison - {}", kit::clip(&kit::line(ui::text(&now.extra, "question")), 60));
    if rows.is_empty() {
        return Some(kit::notice(state, view, "No Matching Models", "Try another word.", &[]));
    }
    let props = json!({"searchBarPlaceholder": "Search models", "isShowingDetail": true, "isLoading": now.phase == task::Phase::Working});
    Some(kit::finish(state, view, &title, ui::node("List", props, rows)))
}

/// The text of one answer, or of all of them.
pub fn text(payload: &Value, at: Option<u64>) -> Result<String, String> {
    let now = task::run(payload).ok_or("There is no comparison")?.snapshot();
    let models = kit::list(&now.extra["models"]);
    match at {
        Some(at) => {
            let row = usize::try_from(at).ok().and_then(|at| models.get(at)).ok_or("This answer no longer exists")?;
            Ok(ui::text(row, "text").trim().to_owned())
        }
        None => Ok(together(models)),
    }
}

fn together(models: &[Value]) -> String {
    let part = |row: &Value| match ui::text(row, "text").trim() {
        "" => format!("{}:\n(no answer)\n", ui::text(row, "model")),
        text => format!("{}:\n{text}\n", ui::text(row, "model")),
    };
    models.iter().map(part).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_answers_are_copied_with_their_models() {
        assert_eq!(together(&[json!({"model": "a/b", "text": "Да "}), json!({"model": "c/d", "text": ""})]), "a/b:\nДа\n\nc/d:\n(no answer)\n");
        assert_eq!(names(&json!(["a", 5, "b"])), ["a", "b"]);
    }
}
