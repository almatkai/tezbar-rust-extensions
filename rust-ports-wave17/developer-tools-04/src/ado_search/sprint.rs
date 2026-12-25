//! The work items of a sprint, under their stories or by state.
use super::{api::{segment, Azure, quoted}, items::{self, Around, STORE}};
use crate::kit::{self, array, id, text, After, Fault, Page, View};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_extension_sdk::ExtensionContext;

/// Used when the project does not say which types its backlogs hold.
const STORIES: [&str; 5] = ["User Story", "Product Backlog Item", "Requirement", "Feature", "Epic"];

/// The saved sprint, or the current one, or the last one that ended, or the first.
fn choose<'a>(sprints: &'a [Value], saved: &str) -> Option<&'a Value> {
    let when = |name: &str| sprints.iter().rfind(|sprint| sprint["when"] == name);
    sprints.iter().find(|sprint| !saved.is_empty() && sprint["id"] == saved).or_else(|| when("current")).or_else(|| when("past")).or_else(|| sprints.first())
}

async fn story_types(azure: &Azure) -> HashSet<String> {
    let answer = azure.get(&format!("{}/_apis/work/backlogconfiguration", azure.team_path()), &[]).await.unwrap_or_default();
    let levels = array(&answer["portfolioBacklogs"]).iter().chain([&answer["requirementBacklog"]]);
    let types: HashSet<String> = levels.flat_map(|level| array(&level["workItemTypes"])).map(|kind| text(kind, "name").to_owned()).filter(|name| !name.is_empty()).collect();
    if types.is_empty() { STORIES.iter().map(|name| (*name).to_owned()).collect() } else { types }
}

/// The story a work item belongs to: itself, or the nearest one above it.
fn story<'a>(item: &'a Value, known: &'a HashMap<String, Value>, stories: &HashSet<String>) -> Option<&'a Value> {
    let mut item = item;
    for _ in 0..6 {
        if stories.contains(text(item, "type")) {
            return Some(item);
        }
        item = known.get(text(item, "parent"))?;
    }
    None
}

/// The hours of the tasks. Stories usually repeat the hours of their tasks, so they do not count.
fn sums<'a>(rows: impl Iterator<Item = &'a Value>, stories: &HashSet<String>) -> String {
    let mut totals = [0.0; 3];
    for row in rows.filter(|row| !stories.contains(text(row, "type"))) {
        for (total, key) in totals.iter_mut().zip(["done", "left", "estimate"]) {
            *total += row[key].as_f64().unwrap_or(0.0);
        }
    }
    let round = |hours: f64| (hours * 100.0).round() / 100.0;
    let parts: Vec<String> = totals.iter().zip(["done", "left", "estimated"]).filter(|(hours, _)| **hours > 0.0).map(|(hours, word)| format!("{} h {word}", round(*hours))).collect();
    parts.join(", ")
}

/// Orders the rows by group and names the group of each. Items without a story come first.
fn grouped(rows: Vec<Value>, by_state: bool, known: &HashMap<String, Value>, stories: &HashSet<String>) -> Vec<Value> {
    let mut groups: Vec<(String, String, Vec<Value>)> = vec![];
    for row in rows {
        let (key, title) = if by_state {
            (text(&row, "state").to_owned(), text(&row, "state").to_owned())
        } else {
            story(&row, known, stories).map_or_else(
                || (String::new(), "Without a Story".to_owned()),
                |story| (text(story, "id").to_owned(), format!("#{} {} · {}", text(story, "id"), text(story, "title"), text(story, "state"))),
            )
        };
        match groups.iter_mut().find(|(known, ..)| *known == key) {
            // The story itself goes above its tasks.
            Some((_, _, rows)) if !by_state && text(&row, "id") == key => rows.insert(0, row),
            Some((_, _, rows)) => rows.push(row),
            None => groups.push((key, title, vec![row])),
        }
    }
    groups.sort_by_key(|(key, ..)| !key.is_empty());
    let mut all = vec![];
    for (_, title, rows) in groups {
        let hours = sums(rows.iter(), stories);
        let title = if hours.is_empty() { title } else { format!("{title} · {hours}") };
        all.extend(rows.into_iter().map(|mut row| {
            row["group"] = json!(title);
            row
        }));
    }
    all
}

pub async fn load(azure: &Azure, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let saved = kit::recall(ctx, STORE).await["sprint"].take();
    let sprints = azure.sprints().await?;
    let Some(sprint) = choose(&sprints, text(&saved, "id")).cloned() else {
        (screen["rows"], screen["sprints"], screen["sprint"]) = (json!([]), json!([]), Value::Null);
        return Ok(());
    };
    let path = format!("{}/_apis/work/teamsettings/iterations/{}/workitems", azure.team_path(), segment(text(&sprint, "id")));
    let answer = azure.get(&path, &[]).await?;
    let mut numbers: Vec<u64> = array(&answer["workItemRelations"]).iter().filter_map(|link| link["target"]["id"].as_u64()).collect();
    if saved["everyone"] != true {
        let wiql = format!("SELECT [System.Id] FROM WorkItems WHERE [System.IterationPath] = {} AND [System.AssignedTo] = @Me", quoted(text(&sprint, "path")));
        let mine: HashSet<u64> = azure.query(&azure.project, &wiql, 5000).await?.0.into_iter().collect();
        numbers.retain(|number| mine.contains(number));
    }
    let mut seen = HashSet::new();
    numbers.retain(|number| seen.insert(*number));
    let mut rows = azure.items(&numbers).await?;
    let (states, hide) = (kit::strings(&saved["states"]), saved["hide"] == true);
    rows.retain(|row| text(row, "state") != "Removed" && (states.is_empty() || states.iter().any(|state| *state == text(row, "state")) != hide));
    let stories = story_types(azure).await;
    let mut known: HashMap<String, Value> = rows.iter().map(|row| (text(row, "id").to_owned(), row.clone())).collect();
    for _ in 0..3 {
        // Only the way up to a story matters.
        let mut missing: Vec<u64> = known.values().filter(|row| !stories.contains(text(row, "type"))).map(|row| text(row, "parent")).filter(|parent| !known.contains_key(*parent)).filter_map(|parent| parent.parse().ok()).collect();
        missing.sort_unstable();
        missing.dedup();
        if missing.is_empty() {
            break;
        }
        let found = azure.items(&missing).await?;
        if found.is_empty() {
            break;
        }
        known.extend(found.into_iter().map(|row| (text(&row, "id").to_owned(), row)));
    }
    let hours = sums(rows.iter(), &stories);
    screen["rows"] = json!(grouped(rows, saved["group"] == "state", &known, &stories));
    (screen["sprints"], screen["sprint"], screen["hours"]) = (json!(sprints), sprint, json!(hours));
    (screen["everyone"], screen["filtered"]) = (saved["everyone"].clone(), json!(!states.is_empty()));
    Ok(())
}

fn label(sprint: &Value) -> String {
    let when = match text(sprint, "when") {
        "current" => "Current: ",
        "future" => "Upcoming: ",
        _ => "",
    };
    let days = items::period(sprint);
    format!("{when}{}{}", text(sprint, "name"), if days.is_empty() { days } else { format!(" ({days})") })
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let details = screen["aside"] == true;
    let around = Around { picked: None, details, settings: Some("sprint-settings") };
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |item| format!("{}\n{}", items::words(item), text(item, "group")));
    let rows: Vec<(String, Value)> = rows.into_iter().map(|item| (text(item, "group").to_owned(), items::row(view, screen, item, &around))).collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Change Settings", "sprint-settings", Value::Null), view.action("New Work Item", "create", Value::Null), kit::refresh(view)];
        let (title, message) = if screen["sprint"].is_null() {
            ("No Sprints", "The team has no sprints. Another team can be entered in the extension settings.")
        } else if screen["filtered"] == true {
            ("No Work Items", "No work item of this sprint has the states you chose.")
        } else if screen["everyone"] == true {
            ("No Work Items", "Nothing is planned in this sprint.")
        } else {
            ("No Work Items", "Nothing in this sprint is assigned to you. The settings can show the whole team.")
        };
        children.push(kit::nothing(screen, title, message, &ids));
    }
    let mut root = kit::searchable(screen, "Search by number, title, story or person", hidden, children);
    root["props"]["isShowingDetail"] = json!(details);
    let sprints = array(&screen["sprints"]);
    if !sprints.is_empty() {
        let of = |when: &'static str| sprints.iter().filter(move |sprint| sprint["when"] == when);
        let ended = sprints.iter().rev().filter(|sprint| sprint["when"] != "current" && sprint["when"] != "future").take(80);
        let options: Vec<(String, String)> = of("current").chain(of("future")).chain(ended).map(|sprint| (id(&sprint["id"]), label(sprint))).collect();
        root["props"]["searchBarAccessory"] = view.dropdown("Sprint", &id(&screen["sprint"]["id"]), "sprint", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    }
    let title = match (text(&screen["sprint"], "name"), text(screen, "hours")) {
        ("", _) => "Sprint".to_owned(),
        (name, "") => name.to_owned(),
        (name, hours) => format!("{name}: {hours}"),
    };
    Page::new(title, root)
}

/// Shows another sprint and remembers it. The current one is not remembered, so that the next
/// sprint shows by itself when it begins.
pub async fn pick(ctx: &ExtensionContext, chosen: &str, screen: &Value) -> Result<After, Fault> {
    let current = array(&screen["sprints"]).iter().any(|sprint| sprint["id"] == chosen && sprint["when"] == "current");
    let keep = if current { Value::Null } else { json!(chosen) };
    kit::change(ctx, STORE, move |saved| {
        if !saved["sprint"].is_object() {
            saved["sprint"] = json!({});
        }
        saved["sprint"]["id"] = keep;
        Ok(())
    })
    .await?;
    Ok(After::Reload)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(number: u32, kind: &str, parent: &str, left: f64) -> Value {
        json!({"id": number.to_string(), "type": kind, "title": format!("T{number}"), "state": "Active", "parent": parent, "left": left, "done": null, "estimate": null})
    }

    #[test]
    fn tasks_stand_under_their_story() {
        let stories: HashSet<String> = ["User Story".to_owned()].into();
        let rows = vec![row(3, "Task", "1", 2.0), row(4, "Task", "", 1.5), row(1, "User Story", "9", 50.0), row(5, "Task", "3", 0.25), row(6, "Bug", "2", 0.0)];
        let mut known: HashMap<String, Value> = rows.iter().map(|row| (text(row, "id").to_owned(), row.clone())).collect();
        known.insert("2".into(), row(2, "User Story", "", 0.0));
        let all = grouped(rows.clone(), false, &known, &stories);
        let order: Vec<(&str, &str)> = all.iter().map(|row| (text(row, "id"), text(row, "group"))).collect();
        let first = "#1 T1 · Active · 2.25 h left";
        assert_eq!(order, [("4", "Without a Story · 1.5 h left"), ("1", first), ("3", first), ("5", first), ("6", "#2 T2 · Active")]);
        assert_eq!(text(&grouped(rows, true, &known, &stories)[0], "group"), "Active · 3.75 h left");
        // Parents in a circle end the search.
        let circle: HashMap<String, Value> = [("7".to_owned(), row(7, "Task", "8", 0.0)), ("8".to_owned(), row(8, "Task", "7", 0.0))].into();
        assert_eq!(story(&circle["7"], &circle, &stories), None);
    }

    #[test]
    fn the_current_sprint_is_shown_unless_another_was_chosen() {
        let sprints = [json!({"id": "a", "when": "past"}), json!({"id": "b", "when": "current"}), json!({"id": "c", "when": "future"})];
        assert_eq!(choose(&sprints, "").map(|s| &s["id"]), Some(&json!("b")));
        assert_eq!(choose(&sprints, "c").map(|s| &s["id"]), Some(&json!("c")));
        assert_eq!(choose(&sprints, "gone").map(|s| &s["id"]), Some(&json!("b")));
        assert_eq!(choose(&sprints[..1], "").map(|s| &s["id"]), Some(&json!("a")));
        assert_eq!(choose(&[], "a"), None);
    }
}
