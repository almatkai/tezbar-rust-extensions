//! Useless Facts: a random fact or the fact of the day from uselessfacts.jsph.pl.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://uselessfacts.jsph.pl/api/v2/facts";

/// Name of the feed, title of the screen and label of the action that loads it again.
fn kind(command: &str) -> (&'static str, &'static str, &'static str) {
    match command {
        "today-s-useless-fact" => ("today", "Today's Useless Fact", "Reload Today's Useless Fact"),
        _ => ("random", "Random Useless Fact", "Get Another Useless Fact"),
    }
}

async fn load(feed: &str) -> Result<Value, String> {
    let request = web::Request::get(format!("{API}/{feed}")).header("Accept", "application/json").limit(256 * 1024);
    let fact = shared::send("The fact service", request).await?.json()?;
    if shared::show(&fact["text"]).is_empty() {
        return Err("The fact service did not send a fact".into());
    }
    Ok(fact)
}

fn draw(state: &mut Value, title: &str, again: &str) -> Value {
    let fact = state["fact"].clone();
    let text = shared::show(&fact["text"]);
    let (source, permalink) = (ui::text(&fact, "source_url"), ui::text(&fact, "permalink"));
    let mut view = ui::View::default();
    let mut actions = vec![
        view.action(again, "refresh", Value::Null),
        view.action("Copy Useless Fact", "copy", text.as_str()),
        view.action("Copy All as JSON", "copy", fact.to_string()),
    ];
    for (label, link) in [("Open Source", source), ("Open Permalink", permalink)] {
        if let Some(link) = web::safe_link(link) {
            actions.push(view.action(label, "open", link));
        }
    }
    let mut rows = shared::labels("Detail", &[("ID", shared::show(&fact["id"]))]);
    rows.extend(shared::link("Detail", "Source", &shared::show(&fact["source"]), source));
    rows.extend(shared::tags("Detail", "Language", &[shared::show(&fact["language"])]));
    rows.extend(shared::link("Detail", "Permalink", "", permalink));
    let root = shared::detail(&format!("# {}", ui::escape_markdown(&text)), &actions, rows);
    shared::finish(state, view, title, root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (feed, title, again) = kind(command);
    match shared::step(ctx, op, payload, state, json!({"v": "fact"})).await? {
        Step::Show(_) => {}
        Step::Other => return Ok(draw(state, title, again)),
        Step::Done(reply) => return Ok(reply),
    }
    match load(feed).await {
        Ok(fact) => state["fact"] = fact,
        // The fact on screen stays, with a notice.
        Err(reason) if state["fact"].is_object() => return Err(reason),
        Err(reason) => return Ok(shared::failed(state, title, &reason)),
    }
    Ok(draw(state, title, again))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_with_odd_fields_is_still_shown() {
        let mut state = json!({"nav": [{}], "fact": {"text": "A *b* <c>", "source_url": "javascript:1", "language": 7}});
        let view = draw(&mut state, "T", "Again");
        assert_eq!(view["root"]["props"]["markdown"], "# A \\*b\\* \\<c\\>");
        assert_eq!(view["actions"].as_array().map(Vec::len), Some(3));
    }
}
