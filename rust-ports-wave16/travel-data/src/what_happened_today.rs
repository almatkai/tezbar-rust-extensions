//! What Happened Today: the events that Wikipedia selects for a day of the year.
use crate::shared::{self, list, Problem, ACT, RUN};
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const FEED: &str = "https://api.wikimedia.org/feed/v1/wikipedia/en/onthisday/selected/";

/// Every day of a leap year.
fn days() -> impl Iterator<Item = NaiveDate> {
    NaiveDate::from_ymd_opt(2024, 1, 1).into_iter().flat_map(|first| first.iter_days().take(366))
}

fn name(day: NaiveDate) -> String {
    day.format("%B %-d").to_string()
}

fn day(state: &Value) -> NaiveDate {
    let chosen = ui::text(state, "day");
    days().find(|day| name(*day) == chosen).unwrap_or_else(|| Local::now().date_naive())
}

/// Only what the screens show, so that the session stays small.
fn events(data: &Value) -> Option<Vec<Value>> {
    let page = |page: &Value| {
        let title = [&page["normalizedtitle"], &page["titles"]["normalized"], &page["title"]].into_iter().find_map(Value::as_str);
        json!({
            "title": title.unwrap_or("Article"),
            "text": ui::bounded(ui::text(page, "extract"), 3000),
            "url": page["content_urls"]["desktop"]["page"],
            "image": page["thumbnail"]["source"],
        })
    };
    let event = |item: &Value| {
        let pages: Vec<Value> = list(&item["pages"]).iter().take(20).map(page).collect();
        json!({"text": ui::clean_line(ui::text(item, "text"), 1000), "year": item["year"], "pages": pages})
    };
    let items = data["selected"].as_array()?.iter().filter(|item| !ui::text(item, "text").trim().is_empty());
    Some(items.map(event).collect())
}

async fn fetch(day: NaiveDate) -> Result<Value, Problem> {
    let url = format!("{FEED}{:02}/{:02}", day.month(), day.day());
    let reply = web::Request::get(url).limit(8 * 1024 * 1024).timeout(20).send().await?;
    let events = events(&shared::answer(reply, "")?).ok_or("Wikipedia sent an answer this extension cannot read")?;
    Ok(events.into())
}

/// Years before the common era are negative.
fn year(value: &Value) -> String {
    match value.as_i64() {
        Some(year) if year < 0 => format!("{} BC", -year),
        Some(year) => year.to_string(),
        None => String::new(),
    }
}

fn show(state: &mut Value) -> Value {
    let day = day(state);
    let mut view = ui::View::default();
    let options: Vec<(String, String)> = days().map(|day| (name(day), day.format("%b %d (%-m/%-d)").to_string())).collect();
    let menu = view.dropdown("Select a date", &name(day), "day", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    let stories = list(&state["result"]["data"]);
    let child = if !state["result"]["data"].is_array() {
        shared::failed(&mut view, "Could not load the events", &state["result"])
    } else if stories.is_empty() {
        let refresh = [view.action("Refresh", "refresh", Value::Null)];
        ui::empty("List.EmptyView", "No events for this day", "Choose another date.", &refresh)
    } else {
        let mut rows = vec![];
        for (index, story) in stories.iter().enumerate() {
            let actions = vec![view.action("Show Details", "details", index), view.action("Refresh", "refresh", Value::Null)];
            let pages = list(&story["pages"]).len();
            let mut row = ui::list_item(&index.to_string(), ui::text(story, "text"), "", None, actions);
            shared::notes(&mut row, [year(&story["year"]), format!("{pages} article{}", if pages == 1 { "" } else { "s" })]);
            rows.push(row);
        }
        ui::section(&name(day), rows)
    };
    let props = json!({"searchBarPlaceholder": "Filter events", "searchBarAccessory": menu});
    shared::finish(view, state, "Wikipedia On This Day", ui::node("List", props, vec![child]))
}

fn markdown(story: &Value, day: NaiveDate) -> String {
    let pages = list(&story["pages"]);
    let mut text = format!("## {}, {}\n\n### {}", name(day), year(&story["year"]), shared::safe(ui::text(story, "text")));
    if !pages.is_empty() {
        text.push_str(&format!("\n\n### Related Articles ({})", pages.len()));
    }
    for page in pages {
        let title = shared::safe(ui::text(page, "title"));
        let heading = shared::target(ui::text(page, "url")).map_or(title.clone(), |url| format!("[{title}]({url})"));
        text.push_str(&format!("\n\n---\n\n### {heading}\n\n{}", shared::safe(ui::text(page, "text"))));
        let image = shared::image(ui::text(page, "image"));
        if !image.is_empty() {
            text.push_str(&format!("\n\n{image}"));
        }
    }
    text
}

fn details(state: &mut Value, index: usize) -> Option<Value> {
    let story = state["result"]["data"].get(index)?.clone();
    let mut view = ui::View::default();
    let mut actions = vec![];
    for page in list(&story["pages"]) {
        if let Some(url) = page["url"].as_str().filter(|url| shared::target(url).is_some()) {
            let title = format!("Open \"{}\"", ui::clean_line(ui::text(page, "title"), 80));
            actions.push(view.action(&title, "open", url));
        }
    }
    let back = view.callback("back", Value::Null);
    let root = ui::node("Detail", json!({"markdown": markdown(&story, day(state)), "actionIds": actions, "backActionId": back}), vec![]);
    Some(shared::finish(view, state, "Event", root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN => ("today".to_owned(), Value::Null),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "today" => *state = json!({"day": name(Local::now().date_naive())}),
        "day" => *state = json!({"day": payload["formValues"]["value"]}),
        "details" => {
            if let Some(reply) = data.as_u64().and_then(|index| details(state, index as usize)) {
                return Ok(reply);
            }
        }
        _ => {}
    }
    if matches!(verb.as_str(), "today" | "day" | "refresh") {
        state["result"] = shared::outcome(fetch(day(state)).await);
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_day_can_be_chosen() {
        let names: Vec<String> = days().map(name).collect();
        assert_eq!((names.len(), names[59].as_str(), names[365].as_str()), (366, "February 29", "December 31"));
        assert_eq!(day(&json!({"day": "March 1"})), NaiveDate::from_ymd_opt(2024, 3, 1).unwrap());
        assert_eq!(day(&json!({"day": "Smarch 1"})), Local::now().date_naive());
    }

    #[test]
    fn a_story_lists_its_articles() {
        let page = json!({"normalizedtitle": "A [b]", "extract": "Text", "content_urls": {"desktop": {"page": "https://en.wikipedia.org/wiki/A_(b)"}}});
        let data = json!({"selected": [{"text": "It *happened*", "year": -44, "pages": [page, {"thumbnail": {"source": "javascript:x"}}]}, {"text": ""}]});
        let events = events(&data).unwrap();
        assert_eq!(events.len(), 1);
        let text = markdown(&events[0], NaiveDate::from_ymd_opt(2024, 3, 15).unwrap());
        assert!(text.starts_with("## March 15, 44 BC\n\n### It \\*happened\\*\n\n### Related Articles (2)"), "{text}");
        assert!(text.contains("### [A \\[b\\]](https://en.wikipedia.org/wiki/A_%28b%29)") && text.ends_with("### Article\n\n"), "{text}");
        assert!(super::events(&json!({"type": "error"})).is_none());
    }
}
