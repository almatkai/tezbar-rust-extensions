//! WCAG 2.2: every success criterion, from the data file that W3C publishes.
use crate::{
    docs::{self, Listing, Step},
    html,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const DATA: &str = "https://www.w3.org/WAI/WCAG22/wcag.json";
const STANDARD: &str = "https://www.w3.org/TR/WCAG22/";
const EXPLAINED: &str = "https://www.w3.org/WAI/WCAG22/Understanding/";
const LEVELS: [(&str, &str); 4] = [("", "All Conformance Levels"), ("A", "A"), ("AA", "AA"), ("AAA", "AAA")];

fn entry(criterion: &Value, section: &str) -> Option<Value> {
    let id = ui::text(criterion, "id");
    // Criterion 4.1.1 is still in the file, but WCAG 2.2 removed it.
    let current = docs::list(&criterion["versions"]).iter().any(|version| version == "2.2");
    let plain = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (current && plain).then(|| {
        let title = format!("{} {}", ui::text(criterion, "num"), ui::text(criterion, "handle"));
        json!({
            "id": id,
            "title": ui::clean_line(&title, 300),
            "text": ui::clean_line(ui::text(criterion, "title"), 1000),
            "level": ui::text(criterion, "level"),
            "content": ui::text(criterion, "content"),
            "section": section,
        })
    })
}

fn criteria(data: &Value) -> Vec<Value> {
    let mut found = vec![];
    for guideline in docs::list(&data["principles"]).iter().flat_map(|p| docs::list(&p["guidelines"])) {
        let section = format!("{} {}", ui::text(guideline, "num"), ui::text(guideline, "handle"));
        found.extend(docs::list(&guideline["successcriteria"]).iter().filter_map(|c| entry(c, &section)));
    }
    found
}

async fn load() -> Result<Vec<Value>, String> {
    let found = criteria(&docs::get_json(DATA, 8 * 1024 * 1024).await?);
    if found.is_empty() {
        return Err("The WCAG data file has changed and could not be read".into());
    }
    Ok(found)
}

fn links(view: &mut ui::View, id: &str) -> Vec<String> {
    let mut actions = view.link_actions("Open Guideline in Browser", "Copy URL", &format!("{STANDARD}#{id}"));
    actions.push(view.action("Open Explanation", "open", format!("{EXPLAINED}{id}.html")));
    actions
}

fn show_criterion(state: &mut Value) -> Value {
    let row = state["screen"]["row"].clone();
    let mut view = ui::View::default();
    let actions = links(&mut view, ui::text(&row, "id"));
    let facts = [("Level", "level"), ("Guideline", "section")].map(|(label, key)| docs::fact(label, ui::text(&row, key)));
    let title = ui::text(&row, "title");
    let content = html::markdown(ui::text(&row, "content"), STANDARD, "");
    let text = format!("# {}\n\n{content}", ui::escape_markdown(title));
    docs::show_page(view, state, title, &text, actions, facts.to_vec())
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let level = LEVELS.iter().find(|(id, _)| *id == ui::text(state, "level")).map_or("", |(id, _)| id);
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "WCAG 2.2",
        placeholder: "Search success criteria",
        nothing: "No criteria",
        dropdown: Some(view.dropdown("Level", level, "level", LEVELS.into_iter())),
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "criteria", force, load()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, STANDARD),
    };
    listing.warning = loaded.warning;
    let known = docs::list(&loaded.data);
    let rows: Vec<Value> = known.iter().filter(|c| level.is_empty() || c["level"] == level).cloned().collect();
    docs::show_list(view, state, listing, &rows, |view, row| {
        let id = ui::text(row, "id");
        let mut actions = links(view, id);
        actions.insert(1, view.action("Read Criterion", "read", row.clone()));
        let mut item = ui::list_item(id, ui::text(row, "title"), ui::text(row, "text"), None, actions);
        item["props"]["accessories"] = json!([{"tag": row["level"]}]);
        item
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, row) => {
            match verb.as_str() {
                "level" => state["level"] = docs::chosen(payload).into(),
                "read" => docs::push(state, json!({"page": true, "row": row})),
                _ => return Ok(sdk::unchanged()),
            }
            false
        }
    };
    if state["screen"].is_object() {
        return Ok(show_criterion(state));
    }
    Ok(show_list(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_current_criteria_are_listed() {
        let criterion = |id: &str, num: &str, versions: Value| {
            json!({"id": id, "num": num, "handle": "Name", "title": "Long\ntext", "level": "AA", "content": "<p>x</p>", "versions": versions})
        };
        let list = json!([
            criterion("a-b", "1.1.1", json!(["2.0", "2.2"])),
            criterion("old", "4.1.1", json!(["2.0"])),
            criterion("x\"y", "1", json!(["2.2"])),
            {}
        ]);
        let data = json!({"principles": [{"guidelines": [{"num": "1.1", "handle": "Text", "successcriteria": list}]}, {}]});
        let expected = json!({"id": "a-b", "title": "1.1.1 Name", "text": "Long text", "level": "AA", "content": "<p>x</p>", "section": "1.1 Text"});
        assert_eq!(criteria(&data), [expected]);
        assert!(criteria(&json!([])).is_empty());
    }
}
