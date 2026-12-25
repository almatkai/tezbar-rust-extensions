//! Jokes: one to ten jokes from JokeAPI, always in its safe mode.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const TITLE: &str = "Jokes";
const CATEGORIES: [&str; 6] = ["Any", "Misc", "Programming", "Pun", "Spooky", "Christmas"];

fn address(arguments: &Value) -> String {
    let asked = ui::text(arguments, "category");
    let category = CATEGORIES.iter().find(|name| **name == asked).copied().unwrap_or("Any");
    let mut address = format!("https://v2.jokeapi.dev/joke/{category}?format=json");
    if let Some(amount) = shared::int(&arguments["amount"]).filter(|amount| (1..=10).contains(amount)) {
        address.push_str(&format!("&amount={amount}"));
    }
    if let Some(kind) = ["single", "twopart"].iter().find(|kind| **kind == ui::text(arguments, "type")) {
        address.push_str(&format!("&type={kind}"));
    }
    address + "&safe-mode"
}

/// The jokes of an answer. A single joke stands alone, several are in a list.
fn jokes(answer: &Value) -> Vec<&Value> {
    let all = if answer["jokes"].is_array() { shared::list(&answer["jokes"]) } else { std::slice::from_ref(answer) };
    all.iter().filter(|joke| !words(joke).0.is_empty()).take(10).collect()
}

/// The text, and the punch line of a joke in two parts.
fn words(joke: &Value) -> (String, String) {
    let text = |key: &str| ui::bounded(ui::text(joke, key), 8000).trim().to_owned();
    if joke["type"] == "twopart" { (text("setup"), text("delivery")) } else { (text("joke"), String::new()) }
}

fn page(joke: &Value) -> String {
    let (first, second) = words(joke);
    // Every line of a joke starts on its own line, as in a dialogue.
    let lines = |text: &str| ui::escape_markdown(text).replace('\n', "  \n");
    if second.is_empty() { lines(&first) } else { format!("{}\n\n---\n\n{}", lines(&first), lines(&second)) }
}

fn facts(kind: &str, joke: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = shared::tags(kind, "Category", &[shared::show(&joke["category"])]).into_iter().collect();
    rows.extend(shared::labels(kind, &[("Type", shared::show(&joke["type"])), ("ID", shared::show(&joke["id"]))]));
    rows.extend(shared::tags(kind, "Language", &[shared::show(&joke["lang"])]));
    rows
}

fn copy(view: &mut View, joke: &Value) -> String {
    let (first, second) = words(joke);
    let text = if second.is_empty() { first } else { format!("{first}\n{second}") };
    view.action("Copy Joke to Clipboard", "copy", text)
}

fn draw(state: &mut Value, answer: &Value) -> Value {
    let (mut view, found) = (View::default(), jokes(answer));
    let several = answer["jokes"].is_array();
    let again = view.action(if several { "Get New Joke" } else { "Get New Jokes" }, "refresh", Value::Null);
    let root = match found.as_slice() {
        [] => return shared::failed(state, TITLE, "JokeAPI sent no joke"),
        [joke] if !several => {
            let actions = [copy(&mut view, joke), again];
            shared::detail(&page(joke), &actions, facts("Detail", joke))
        }
        all => {
            let rows = all.iter().enumerate().map(|(index, joke)| {
                let actions = [copy(&mut view, joke), again.clone()];
                let row = shared::row(&format!("joke-{index}"), &shared::show(&joke["id"]), "", &[shared::show(&joke["category"])], &actions);
                shared::with_detail(row, &page(joke), facts(shared::PANEL, joke))
            });
            ui::node("List", json!({"isShowingDetail": true}), rows.collect())
        }
    };
    let said = if several { format!("Fetched {}", shared::count(found.len(), "joke")) } else { "Fetched 1 joke".into() };
    shared::with_notice(shared::finish(state, view, TITLE, root), &said, true)
}

/// JokeAPI explains its refusals, for example when no joke fits the choice.
fn refused(state: &mut Value, answer: &Value) -> Value {
    let mut view = View::default();
    let actions = [view.action("Get New Jokes", "refresh", Value::Null)];
    let (message, more) = (shared::show(&answer["message"]), shared::show(&answer["additionalInfo"]));
    let causes: Vec<String> = shared::list(&answer["causedBy"]).iter().take(20).map(shared::show).filter(|cause| !cause.is_empty()).collect();
    let mut page = format!("# Error\n\n{}\n\n---\n\n{}\n", ui::escape_markdown(&message), ui::escape_markdown(&more));
    for cause in &causes {
        page.push_str(&format!("\n- {}", ui::escape_markdown(cause)));
    }
    let internal = if answer["internalError"] == true { "Yes" } else { "No" };
    let when = shared::int(&answer["timestamp"]).and_then(chrono::DateTime::from_timestamp_millis);
    let mut rows = shared::labels("Detail", &[
        ("Internal Error", internal.into()),
        ("Code", shared::show(&answer["code"])),
        ("Message", message.clone()),
        ("Additional Info", more),
        ("Time", when.map(|time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()),
    ]);
    for (index, cause) in causes.into_iter().enumerate() {
        rows.extend(shared::labels("Detail", &[(if index == 0 { "Caused By" } else { "" }, cause)]));
    }
    let root = shared::detail(&page, &actions, rows);
    shared::with_notice(shared::finish(state, view, "Error", root), &message, false)
}

async fn show(state: &mut Value, arguments: &Value) -> Value {
    let reply = match Request::get(address(arguments)).send().await {
        Ok(reply) => reply,
        Err(error) => return shared::failed(state, TITLE, &error),
    };
    // A refusal is an answer with a reason, whatever its status is.
    match (reply.json(), reply.success()) {
        (Ok(answer), _) if answer["error"] == true && answer["message"].is_string() => refused(state, &answer),
        (Ok(answer), Ok(_)) => draw(state, &answer),
        (Err(error), Ok(_)) | (_, Err(error)) => shared::failed(state, TITLE, &error),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({"at": "jokes"})).await? {
        shared::Step::Show(_) if op == "extension:run-command" || op == "extension:invoke-action" => Ok(show(state, &payload["argumentValues"]).await),
        shared::Step::Done(reply) => Ok(reply),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_choices_reach_the_address() {
        let base = "https://v2.jokeapi.dev/joke/";
        assert_eq!(address(&json!({"category": "Pun", "type": "", "amount": ""})), format!("{base}Pun?format=json&safe-mode"));
        assert_eq!(address(&json!({"category": "Any", "type": "twopart", "amount": "3"})), format!("{base}Any?format=json&amount=3&type=twopart&safe-mode"));
        assert_eq!(address(&json!({"category": "../x?", "type": "a&b", "amount": "99"})), format!("{base}Any?format=json&safe-mode"));
    }

    #[test]
    fn both_kinds_of_jokes_are_read() {
        let two = json!({"type": "twopart", "setup": "Why *this*?", "delivery": "Because.\nReally."});
        assert_eq!(page(&two), "Why \\*this\\*?\n\n---\n\nBecause\\.  \nReally\\.");
        assert_eq!(jokes(&json!({"jokes": [two, {"type": "single"}, 5, null]})).len(), 1);
        assert_eq!(jokes(&json!({"type": "single", "joke": "ж🎉"})).len(), 1);
        assert!(jokes(&json!({"odd": 1})).is_empty() && jokes(&json!([])).is_empty());
    }
}
