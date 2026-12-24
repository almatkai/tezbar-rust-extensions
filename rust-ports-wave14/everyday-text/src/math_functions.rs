//! Math Functions: a calculator that evaluates while you type.
mod engine;

use crate::shared;
use engine::FUNCTIONS;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "angle-mode";

fn preferred(payload: &Value) -> &'static str {
    if payload["preferences"]["angleMode"] == "degrees" { "degrees" } else { "radians" }
}

/// The chosen mode counts until the preference itself changes.
fn active(store: &Value, preference: &'static str) -> &'static str {
    match (store["preference"] == preference, store["mode"].as_str()) {
        (true, Some("degrees")) => "degrees",
        (true, Some("radians")) => "radians",
        _ => preference,
    }
}

async fn toggle(ctx: &ExtensionContext, preference: &'static str) -> Result<&'static str, String> {
    let store = sdk::update_store(ctx, STORE, move |store| {
        let next = if active(store, preference) == "degrees" { "radians" } else { "degrees" };
        (store["mode"], store["preference"]) = (json!(next), json!(preference));
        Ok(())
    });
    store.await?;
    Ok(active(&sdk::read_store(ctx, STORE).await?, preference))
}

/// Splits off the function name being typed at the end: `sum(1, fac` and `sum(1, fac(`.
fn unfinished_word(query: &str) -> Option<(&str, &str)> {
    let text = query.strip_suffix('(').unwrap_or(query);
    let start = text.rfind(|c: char| !c.is_ascii_alphanumeric()).map_or(0, |at| {
        at + text[at..].chars().next().map_or(0, char::len_utf8)
    });
    let (before, word) = text.split_at(start);
    word.starts_with(|c: char| c.is_ascii_alphabetic()).then_some((before, word))
}

fn function_rows(view: &mut ui::View, query: &str) -> Vec<Value> {
    let (before, word) = match unfinished_word(query) {
        Some((before, word)) => (before, word.to_lowercase()),
        None if query.trim().is_empty() => ("", String::new()),
        None => return vec![],
    };
    FUNCTIONS
        .iter()
        .filter(|(name, ..)| name.to_lowercase().starts_with(&word))
        .map(|(name, about, example)| {
            let ids = vec![
                view.action("Use This Function", "use", format!("{before}{name}(")),
                view.action("Copy Example", "copy", *example),
            ];
            ui::list_item(&format!("function-{name}"), name, about, Some(example), ids)
        })
        .collect()
}

fn show(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let degrees = state["mode"] == "degrees";
    let mut view = ui::View::default();
    let mut children = vec![];
    if query.trim().is_empty() {
        children.push(ui::section("Functions", function_rows(&mut view, "")));
    } else {
        let completed = engine::complete(&query);
        match engine::evaluate(&completed, degrees) {
            Ok(value) => {
                let value = shared::number_text(value);
                let mut ids = vec![view.action("Copy Result", "copy", value.as_str())];
                ids.push(view.action("Copy Whole Calculation", "copy", format!("{completed} = {value}")));
                ids.push(view.action(if degrees { "Use Radians" } else { "Use Degrees" }, "toggle", Value::Null));
                shared::shortcut(&mut view, &["cmd", "shift"], "m");
                let subtitle = ui::clean_line(&completed, 300);
                children.push(ui::list_item("result", &value, &subtitle, Some(if degrees { "DEG" } else { "RAD" }), ids));
            }
            Err(reason) => {
                let rows = function_rows(&mut view, &query);
                children.push(if rows.is_empty() {
                    ui::empty("List.EmptyView", "No result yet", &reason, &[])
                } else {
                    ui::section("Matching Functions", rows)
                });
            }
        }
    }
    let props = json!({
        "filtering": false, "__hasServerSearch": true, "searchText": query,
        "searchBarPlaceholder": "Type a calculation, like sum(5, 7) or lcm(12, 18)",
    });
    view.finish(state, "Math Functions", ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preference = preferred(payload);
    if command == "toggle-degree-radian-mode" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        let mode = toggle(ctx, preference).await?;
        return Ok(sdk::no_view(&format!("Angles are now in {mode}")));
    }
    match op {
        "extension:run-command" => {
            // A damaged store must not stop the calculator.
            state["mode"] = json!(active(&sdk::read_store(ctx, STORE).await.unwrap_or_default(), preference));
            let texts = [&payload["launchContext"]["searchText"], &payload["searchText"]];
            let text = texts.into_iter().filter_map(Value::as_str).find(|t| !t.is_empty());
            state["query"] = json!(ui::bounded(text.unwrap_or_default(), 10_000));
        }
        "extension:search-text-changed" => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 10_000)),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await;
            }
            Some((verb, data)) if verb == "use" => {
                // The app fills its search field only when a command opens.
                let launch = json!({"commandName": "math-functions", "launchContext": {"searchText": data}});
                ctx.host("host.window.launchCommand", launch).await?;
                return Ok(sdk::unchanged());
            }
            Some((verb, _)) if verb == "toggle" => {
                let mode = toggle(ctx, preference).await?;
                state["mode"] = json!(mode);
                return Ok(shared::with_notice(show(state), &format!("Angles are now in {mode}"), true));
            }
            _ => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_preference_wins_over_an_old_choice() {
        let store = json!({"mode": "degrees", "preference": "radians"});
        assert_eq!(active(&store, "radians"), "degrees");
        assert_eq!(active(&json!({"mode": "radians", "preference": "radians"}), "degrees"), "degrees");
        assert_eq!(active(&json!({"mode": 5, "preference": "degrees"}), "degrees"), "degrees");
        assert_eq!(active(&Value::Null, "radians"), "radians");
    }

    #[test]
    fn the_word_being_typed_is_found() {
        assert_eq!(unfinished_word("sum(1, fac"), Some(("sum(1, ", "fac")));
        assert_eq!(unfinished_word("log10("), Some(("", "log10")));
        assert_eq!(unfinished_word("я+si"), Some(("я+", "si")));
        assert_eq!(unfinished_word("👋ma"), Some(("👋", "ma")));
        for none in ["", "12", "sum(1)", "(", "привет"] {
            assert_eq!(unfinished_word(none), None, "{none}");
        }
    }
}
