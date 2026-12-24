//! Number Research: has anyone searched for this number before? Asking counts as a search on
//! numberresearch.xyz, so a number is sent only when the user asks for it.
use crate::shared::{self, list, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://numberresearch.xyz";
const DIGITS_ONLY: &str = "Type a number with digits only";

fn number(raw: &str) -> Option<&str> {
    let text = raw.trim();
    (!text.is_empty() && text.len() <= 1000 && text.bytes().all(|b| b.is_ascii_digit())).then_some(text)
}

async fn check(state: &mut Value) {
    let wanted = ui::text(state, "number");
    let Some(digits) = number(wanted) else {
        state["result"] = json!({"error": DIGITS_ONLY});
        return;
    };
    state["result"] = match web::Request::post(format!("{SITE}/api/check"), json!({"number": digits})).json().await {
        Ok(reply) if reply["is_new"].is_boolean() => reply,
        Ok(_) => json!({"error": "Number Research sent an answer this extension cannot read"}),
        Err(error) => json!({"error": error}),
    };
}

fn show_number(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let result = &state["result"];
    let digits = ui::text(state, "number");
    let root = if let Some(error) = result["error"].as_str() {
        let mut actions = vec![];
        if number(digits).is_some() {
            actions.push(view.action("Try Again", "check", Value::Null));
        }
        actions.push(view.action("Discover Another Number", "edit", Value::Null));
        actions.push(view.action("Open Number Research", "open", SITE));
        let text = format!("# Could not check the number\n\n{}", ui::escape_markdown(error));
        ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![])
    } else {
        let actions = [
            view.action("Discover Another Number", "edit", Value::Null),
            view.action("Check Again", "check", Value::Null),
            view.action("Copy Number", "copy", digits),
            view.action("Open Number Research", "open", SITE),
        ];
        let text = match result["is_new"] == true {
            true => format!("# A new number\n\nYou are the first to search for **{digits}**."),
            false => format!("# {digits}\n\nSomeone has searched for this number before."),
        };
        let mut root = ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![]);
        root["metadata"] = shared::facts(
            "Detail",
            &[
                ("Number", digits.to_owned()),
                ("Status", if result["is_new"] == true { "New" } else { "Already known" }.to_owned()),
                ("Searches", shared::count(&result["search_count"])),
                ("Discovered", shared::local(ui::text(result, "discovered_at"), "%b %-d, %Y, %H:%M")),
            ],
        );
        root
    };
    shared::finish(view, state, "Discover Number", root)
}

fn form(state: &mut Value, typed: &str, error: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Discover Number", "submit", Value::Null);
    let back = view.callback("back", Value::Null);
    let mut props = json!({"id": "input", "title": "Number", "placeholder": "42", "defaultValue": typed});
    if let Some(error) = error {
        props["error"] = json!(error);
    }
    let field = ui::node("Form.TextField", props, vec![]);
    let root = ui::node("Form", json!({"actionIds": [submit], "backActionId": back}), vec![field]);
    shared::finish(view, state, "Discover Number", root)
}

async fn load_stats(state: &mut Value) {
    state["stats"] = match web::Request::get(format!("{SITE}/api/stats")).json().await {
        Ok(reply) if reply["top_numbers"].is_array() => reply,
        Ok(_) => json!({"error": "Number Research sent an answer this extension cannot read"}),
        Err(error) => json!({"error": error}),
    };
}

fn show_stats(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let stats = &state["stats"];
    let children = if let Some(error) = stats["error"].as_str() {
        vec![shared::failure(&mut view, "Could not load the statistics", error, SITE, false)]
    } else {
        let mut row = |id: &str, title: &str, subtitle: &str, side: &str, copied: &str| {
            let actions = vec![
                view.action("Copy Number", "copy", copied),
                view.action("Open Number Research", "open", SITE),
                view.action("Refresh", "refresh", Value::Null),
            ];
            ui::list_item(id, title, subtitle, Some(side), actions)
        };
        let day = ui::text(stats, "number_of_the_day");
        let total = shared::count(&stats["total_count"]);
        let overview = vec![
            row("day", "Number of the day", "", day, day),
            row("total", "Numbers discovered", "", &total, &stats["total_count"].to_string()),
        ];
        let top = list(&stats["top_numbers"]).iter().take(shared::PAGE).enumerate().map(|(index, entry)| {
            let number = ui::text(entry, "number");
            let searches = format!("{} searches", shared::count(&entry["search_count"]));
            let found = shared::local(ui::text(entry, "discovered_at"), "%b %-d, %Y");
            row(&index.to_string(), number, &searches, &found, number)
        });
        let top = top.collect();
        vec![ui::section("Overview", overview), ui::section("Top numbers", top)]
    };
    let props = json!({"searchBarPlaceholder": "Filter numbers"});
    shared::finish(view, state, "Number Stats", ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let stats = command == "view-stats";
    match op {
        RUN if stats => load_stats(state).await,
        RUN => {
            let wanted = ui::text(&payload["argumentValues"], "number").trim();
            *state = json!({"number": ui::clean_line(wanted, 2000)});
            check(state).await;
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "refresh" => load_stats(state).await,
                "check" => check(state).await,
                "edit" => {
                    let typed = ui::text(state, "number").to_owned();
                    return Ok(form(state, &typed, None));
                }
                "submit" => {
                    let typed = ui::clean_line(ui::text(&payload["formValues"], "input"), 2000);
                    if number(&typed).is_none() {
                        return Ok(form(state, &typed, Some(DIGITS_ONLY)));
                    }
                    state["number"] = json!(typed);
                    check(state).await;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(if stats { show_stats(state) } else { show_number(state) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_digits_only() {
        assert_eq!(number(" 0042 "), Some("0042"));
        for bad in ["", " ", "-1", "1.5", "1 2", "٤٢", "ж", "😀"] {
            assert_eq!(number(bad), None, "{bad}");
        }
        assert_eq!(number(&"9".repeat(1001)), None);
    }
}
